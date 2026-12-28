//! Drawing a surface's view tree with Direct2D.
//!
//! [`frame`] draws the whole tree of a surface into its window's swap
//! chain and presents it; [`snapshot`] draws it into an offscreen bitmap
//! and reads the pixels back (`nsh test`'s screenshots). Both go through
//! [`draw_view`], which draws one view and its subtree in this order:
//!
//! 1. shadows and background ([`crate::decor::draw_background`]), then
//!    the shader ([`crate::shader`]) clipped to the rounded bounds,
//! 2. the content, clipped to the bounds: text, image, canvas,
//! 3. the children (clipped to the rounded bounds when the view clips),
//! 4. the hosted items ([`crate::view::Native`]) and the scroll indicator,
//! 5. the border ([`crate::decor::draw_border`]),
//!
//! all inside an opacity layer when the view is translucent, bounded by
//! the area the subtree draws in (a layer is a surface of the size of its
//! bounds and the clip: an unbounded one is as large as the window). A
//! translucent view that paints only its background color takes no layer:
//! the color is faded instead, which is the same. A view whose
//! transform is projective (perspective, `rotateX` with a perspective) is
//! drawn into an offscreen bitmap first and mapped with
//! `DrawBitmap`'s perspective transform; every other transform is a 3x2
//! world transform.
//!
//! Coordinates are points (Direct2D DIPs: the context's DPI is the
//! window's scale times 96).
//!
//! A window with web views draws the same single pass, split at each web
//! view ([`crate::compose`]): reaching one records where it goes
//! ([`DrawCx::compose`]), and the next thing drawn first moves the context
//! to the next layer above it ([`DrawCx::realize`]: the clips and opacity
//! layers pushed so far are popped, the target changes, and they are
//! pushed again). Without a composition, `realize` is one test of an
//! `Option`: the frame is the one swap chain, as before.

mod corner_clip;
mod motion_cache;

use std::{cell::RefCell, rc::Rc};

use nsh_core::{BlendMode, Bounds, ClipPath, Color, CornerRadii, Points, Size, ViewKind};
use rustc_hash::FxHashMap;
use windows::{
    Win32::{
        Foundation::{D2DERR_RECREATE_TARGET, E_INVALIDARG, E_OUTOFMEMORY, HWND, RECT},
        Graphics::{
            Direct2D::{
                Common::{
                    D2D_POINT_2U, D2D_RECT_F, D2D_RECT_U, D2D_SIZE_U, D2D1_ALPHA_MODE_IGNORE,
                    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
                },
                D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ,
                D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
                D2D1_INTERPOLATION_MODE_LINEAR, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                D2D1_LAYER_OPTIONS1, D2D1_LAYER_OPTIONS1_IGNORE_ALPHA,
                D2D1_LAYER_OPTIONS1_INITIALIZE_FROM_BACKGROUND, D2D1_LAYER_OPTIONS1_NONE,
                D2D1_LAYER_PARAMETERS1, D2D1_MAP_OPTIONS_READ, D2D1_ROUNDED_RECT, ID2D1Bitmap1,
                ID2D1Brush, ID2D1DeviceContext, ID2D1Geometry, ID2D1Image, ID2D1SolidColorBrush,
            },
            DirectWrite::IDWriteRenderingParams,
            Dxgi::{
                Common::DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ERROR_DEVICE_HUNG,
                DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET,
                DXGI_ERROR_DRIVER_INTERNAL_ERROR, DXGI_ERROR_INVALID_CALL,
                DXGI_ERROR_MODE_CHANGE_IN_PROGRESS, DXGI_ERROR_NOT_CURRENTLY_AVAILABLE,
            },
        },
    },
    core::Interface,
};
use windows_numerics::Matrix3x2;

pub(crate) use self::motion_cache::{
    clear_motion_caches, clear_subtree_motion_caches, clear_surface_motion_caches,
    drop_anim_motion_caches, drop_motion_cache, drop_view_motion_cache,
};
#[cfg(test)]
pub(crate) use self::motion_cache::{motion_cache_bypassed_for_test, motion_cache_bytes_for_test};
use crate::{
    compose::{Composition, Placement},
    geom::Mat4,
    gfx::{self, Gfx, SwapChain},
    surface::Surface,
    view::{Hosted, NshView, ViewState},
};

/// A color as Direct2D's (straight alpha; Direct2D premultiplies).
pub(crate) fn color_f(c: Color) -> D2D1_COLOR_F {
    let (r, g, b, a) = c.to_f64();
    D2D1_COLOR_F {
        r: r as f32,
        g: g as f32,
        b: b as f32,
        a: a as f32,
    }
}

/// A rectangle as Direct2D's.
pub(crate) fn rect_f(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

/// An unbounded rectangle (layer content bounds).
pub(crate) const INFINITE: D2D_RECT_F = D2D_RECT_F {
    left: -1.0e7,
    top: -1.0e7,
    right: 1.0e7,
    bottom: 1.0e7,
};

/// What was pushed on the context, to pop it the same way (and push it
/// again: [`DrawCx::flatten`]).
enum Pushed {
    /// A layer: its opacity, mask, opacity brush (`maskImage`), content
    /// bounds and options, with the transform it was pushed with and
    /// precomputed world-space mask bounds so [`DrawCx::clip_bounds`] never
    /// calls COM `GetBounds` per child view.
    Layer {
        transform: Matrix3x2,
        opacity: f32,
        mask: Option<ID2D1Geometry>,
        brush: Option<ID2D1Brush>,
        world_bounds: Option<D2D_RECT_F>,
        bounds: D2D_RECT_F,
        options: D2D1_LAYER_OPTIONS1,
        /// The rounded rectangle this layer clips to, when it is a
        /// rounded clip ([`DrawCx::clip_rounded`]): its bounds and radii
        /// in the coordinates it was pushed with, for the placements of
        /// the composed items it contains.
        rounded: Option<(D2D_RECT_F, CornerRadii)>,
    },
    /// An axis-aligned clip, with the transform it was pushed with and its
    /// precomputed world-space bounds.
    Clip {
        transform: Matrix3x2,
        rect: D2D_RECT_F,
        world_bounds: D2D_RECT_F,
        /// The rounded rectangle this clip stands in for, when it is the
        /// rect of a rounded clip ([`DrawCx::clip_rounded`]'s shortcut).
        rounded: Option<(D2D_RECT_F, CornerRadii)>,
    },
}

/// The state of one drawing pass.
pub(crate) struct DrawCx<'a> {
    /// The devices.
    pub(crate) gfx: &'a Gfx,
    /// The context drawn with (the same as `gfx.dc`).
    pub(crate) dc: &'a ID2D1DeviceContext,
    /// The context's DirectWrite settings, shared by command-list recordings.
    pub(crate) text_params: Option<IDWriteRenderingParams>,
    /// The world transform of the view being drawn (its coordinates to
    /// the target's DIPs).
    pub(crate) transform: Mat4,
    /// Pixels per point.
    pub(crate) scale: f32,
    /// The surface draws in its dark appearance.
    pub(crate) dark: bool,
    /// The frame's time (seconds, the animation clock).
    pub(crate) now: f64,
    brush: ID2D1SolidColorBrush,
    pushed: Vec<Pushed>,
    /// Bumped on every push/pop of `pushed` (entries themselves never
    /// mutate their rounded record): the validity key of `clips_cache`.
    push_gen: u64,
    /// The rounded clips of the current pushed stack, reused while it
    /// is unchanged.
    clips_cache: Option<(u64, u32, usize, Rc<[crate::compose::RoundedClip]>)>,
    /// Hosted items drawn in this pass, with their window rectangles.
    pub(crate) drawn: Vec<(Rc<dyn Hosted>, RECT)>,
    /// True when drawing offscreen (a snapshot): child windows are not
    /// moved.
    pub(crate) offscreen: bool,
    /// Native window currently being drawn (main window or app window, or null
    /// when drawing without a host window in tests).
    pub(crate) owner: windows::Win32::Foundation::HWND,
    /// True when the context's target holds what lies behind the view
    /// being drawn (the window's pass, a snapshot), so blend modes and
    /// backdrop filters can read it ([`crate::decor`]); false in passes
    /// drawn offscreen for a filtered or 3D-transformed view.
    pub(crate) backdrop: bool,
    /// The opacity of what is drawn now (the views' around it, multiplied).
    pub(crate) alpha: f32,
    /// The opacity [`DrawCx::solid`] multiplies into its colors: a
    /// translucent view that paints one shape is drawn with it instead of
    /// a layer ([`draw_view`]).
    fade: f32,
    /// The composed items (web views) reached in this pass, in paint
    /// order, with where they go.
    pub(crate) composed: Vec<Composed>,
    /// The views with `windows={{ backdrop }}` a see-through window's pass
    /// reached, in paint order, with where they go ([`crate::backdrop`]);
    /// `None` in other passes.
    pub(crate) backdrops: Option<Vec<Placement>>,
    /// The window's pass of a surface with a composition: what is drawn
    /// after a composed item goes into the next layer.
    pub(crate) split: Option<Split<'a>>,
    /// The clip of the passes around this one (DIPs of the window), for
    /// a pass drawn offscreen in window coordinates.
    clip_base: Option<D2D_RECT_F>,
    /// The window's bounds (DIPs) in the window's pass: views that fall
    /// outside what the window and the clips around them leave visible are
    /// not drawn ([`draw_view`]). `None` in passes drawn offscreen, which
    /// draw everything.
    pub(crate) window: Option<D2D_RECT_F>,
    /// The areas (window DIPs) a partial frame draws: views wholly outside
    /// them are left out. `None`: everything.
    pub(crate) damage: Option<Vec<D2D_RECT_F>>,
    /// The first pushes clip to a partial frame's areas: not part of what
    /// views record as visible ([`DrawCx::visible`]).
    clip_skip: usize,
    /// In a pass drawn offscreen for a view (filters, 3D transforms), where
    /// that view draws in the window: what its subtree records as painted
    /// ([`NshView::set_painted`]).
    pub(crate) group_area: Option<D2D_RECT_F>,
    /// The pass draws the window's frame: views record where they were
    /// painted (not in snapshots, which leave the screen as it is).
    pub(crate) records: bool,
    /// The views whose `backdropFilter` this pass drew: they read what is
    /// behind them, so a partial frame that meets one draws all of it
    /// ([`crate::shader::backdrop_areas_in`]).
    pub(crate) filter_readers: Vec<NshView>,
    /// True when the active target uses `D2D1_ALPHA_MODE_IGNORE` (an opaque
    /// window back buffer), so opaque geometric clip layers can initialize
    /// from the background and draw text as on the window itself.
    opaque_target: bool,
    /// Number of currently open layers pushed with `D2D1_LAYER_OPTIONS1_NONE`
    /// (opacity layers or layers on a premultiplied target). While non-zero,
    /// nested clip layers must also keep alpha intact instead of setting
    /// `IGNORE_ALPHA`.
    translucent_layers: usize,
    /// Key of the surface being drawn (for motion-cache entries and IME sync).
    pub(crate) surface_key: u64,
    /// Snapshot of `surface.whole_change()` for this pass.
    pub(crate) whole_change: u64,
    /// Opaque window background clear color when `opaque_target` and solid.
    pub(crate) window_background: Option<Color>,
    /// True while capturing a motion-cached subtree offscreen so nested
    /// subtrees do not allocate redundant nested motion caches.
    pub(crate) capturing_motion_cache: bool,
}

/// A composed item reached by a pass.
pub(crate) struct Composed {
    /// The item.
    pub(crate) item: Rc<dyn Hosted>,
    /// Where it goes.
    pub(crate) at: Placement,
    /// Its clipping ancestors' rounded rectangles (window pixels).
    pub(crate) clips: Rc<[crate::compose::RoundedClip]>,
}

/// The layers a window's pass draws into ([`DrawCx::realize`]).
pub(crate) struct Split<'a> {
    composition: &'a Composition,
    /// The window's size in pixels.
    size: (u32, u32),
    /// For each layer started, how many composed items are below it.
    pub(crate) layers: Vec<usize>,
    /// A composed item was reached: the next drawing starts a layer.
    pending: bool,
    /// Ending the draw into a target failed.
    pub(crate) error: Option<windows::core::Error>,
}

impl<'a> DrawCx<'a> {
    /// A pass with `dc` (its target set, between `BeginDraw` and
    /// `EndDraw`).
    pub(crate) fn new(
        gfx: &'a Gfx,
        scale: f32,
        dark: bool,
        now: f64,
    ) -> windows::core::Result<Self> {
        Self::with_dc(gfx, &gfx.dc, scale, dark, now)
    }

    fn with_dc(
        gfx: &'a Gfx,
        dc: &'a ID2D1DeviceContext,
        scale: f32,
        dark: bool,
        now: f64,
    ) -> windows::core::Result<Self> {
        let black = color_f(Color::BLACK);
        // SAFETY: COM calls on the live context.
        let (brush, text_params) = unsafe {
            (
                dc.CreateSolidColorBrush(&black, None)?,
                dc.GetTextRenderingParams().ok(),
            )
        };
        Ok(DrawCx {
            gfx,
            dc,
            text_params,
            transform: Mat4::new(),
            scale,
            dark,
            now,
            brush,
            pushed: Vec::new(),
            push_gen: 0,
            clips_cache: None,
            drawn: Vec::new(),
            offscreen: false,
            owner: windows::Win32::Foundation::HWND::default(),
            backdrop: true,
            alpha: 1.0,
            fade: 1.0,
            composed: Vec::new(),
            backdrops: None,
            split: None,
            clip_base: None,
            window: None,
            damage: None,
            clip_skip: 0,
            group_area: None,
            records: false,
            filter_readers: Vec::new(),
            opaque_target: false,
            translucent_layers: 0,
            surface_key: 0,
            whole_change: 0,
            window_background: None,
            capturing_motion_cache: false,
        })
    }

    /// A pass like this one drawing with `dc` (another context of the same
    /// device, its target set and drawing begun) at `scale` pixels per
    /// point: offscreen drawing for filters and 3D transforms
    /// ([`crate::decor`]).
    pub(crate) fn nested<'b>(
        &self,
        dc: &'b ID2D1DeviceContext,
        scale: f32,
    ) -> windows::core::Result<DrawCx<'b>>
    where
        'a: 'b,
    {
        let mut cx = DrawCx::with_dc(self.gfx, dc, scale, self.dark, self.now)?;
        cx.offscreen = self.offscreen;
        cx.owner = self.owner;
        cx.backdrop = false;
        cx.alpha = self.alpha;
        cx.clip_base = Some(self.clip_bounds());
        cx.group_area = self.group_area;
        cx.records = self.records;
        cx.surface_key = self.surface_key;
        cx.whole_change = self.whole_change;
        cx.window_background = self.window_background;
        cx.capturing_motion_cache = self.capturing_motion_cache;
        Ok(cx)
    }

    /// What the window and the clips pushed so far leave visible (DIPs of
    /// the window), in the window's pass.
    fn visible(&self) -> Option<D2D_RECT_F> {
        let window = self.window?;
        let clip = self.clip_bounds();
        Some(D2D_RECT_F {
            left: window.left.max(clip.left),
            top: window.top.max(clip.top),
            right: window.right.min(clip.right),
            bottom: window.bottom.min(clip.bottom),
        })
    }

    /// Visible window-space bounds for content culling (`None` outside a
    /// bounded window pass, such as offscreen filter recording).
    pub(crate) fn visible_window_bounds(&self) -> Option<D2D_RECT_F> {
        self.visible()
    }

    /// Partial-frame damage rectangles in window DIPs (`None` on whole frames).
    pub(crate) fn damage_rects(&self) -> Option<&[D2D_RECT_F]> {
        self.damage.as_deref()
    }

    /// What the clips pushed so far leave visible, in DIPs of the target
    /// (and of the passes around it).
    fn clip_bounds(&self) -> D2D_RECT_F {
        let mut r = self.clip_base.unwrap_or(INFINITE);
        for p in self.pushed.iter().skip(self.clip_skip) {
            let b = match p {
                Pushed::Clip { world_bounds, .. } => *world_bounds,
                Pushed::Layer {
                    world_bounds: Some(b),
                    ..
                } => *b,
                Pushed::Layer { .. } => continue,
            };
            r = crate::compose::intersect(r, b);
        }
        r
    }

    /// The rounded rectangles the clips pushed so far cut to, in window
    /// pixels (`scale` pixels per point), outermost first: a composed
    /// item's visuals are clipped to them as nsh's own drawing is
    /// ([`crate::compose::Portal`]). A clip pushed under a rotated
    /// transform contributes its axis-aligned bounds and radii scaled by
    /// the transform's area factor, as [`Self::clip_bounds`] does.
    fn rounded_clips(&mut self, scale: f32) -> Rc<[crate::compose::RoundedClip]> {
        let key = (self.push_gen, scale.to_bits(), self.clip_skip);
        if let Some((generation, bits, skip, clips)) = &self.clips_cache
            && (*generation, *bits, *skip) == key
        {
            return clips.clone();
        }
        let clips: Rc<[crate::compose::RoundedClip]> = self.collect_clips(scale).into();
        self.clips_cache = Some((key.0, key.1, key.2, clips.clone()));
        clips
    }

    fn collect_clips(&self, scale: f32) -> Vec<crate::compose::RoundedClip> {
        let mut clips = Vec::new();
        for p in self.pushed.iter().skip(self.clip_skip) {
            let (transform, rounded) = match p {
                Pushed::Layer {
                    transform, rounded, ..
                } => (transform, rounded),
                Pushed::Clip {
                    transform, rounded, ..
                } => (transform, rounded),
            };
            let Some((rect, radii)) = rounded else {
                continue;
            };
            let w = crate::compose::map_bounds(transform, rect);
            let rect = D2D_RECT_F {
                left: w.left * scale,
                top: w.top * scale,
                right: w.right * scale,
                bottom: w.bottom * scale,
            };
            if crate::compose::is_empty(&rect) {
                continue;
            }
            let factor = (transform.M11 * transform.M22 - transform.M12 * transform.M21)
                .abs()
                .sqrt();
            let radii = radii.to_array().map(|r| r.0 * scale * factor);
            if radii.iter().all(|&r| r <= 0.0) {
                continue;
            }
            clips.push(crate::compose::RoundedClip { rect, radii });
        }
        clips
    }

    /// A composed item (`item`, `size` points with `radii`, at `m`) is
    /// drawn here: records where it goes, and what follows goes into the
    /// next layer. Its placement, or `None` when clipped away entirely.
    fn compose(
        &mut self,
        item: &Rc<dyn Hosted>,
        m: Mat4,
        size: (f32, f32),
        radii: CornerRadii,
    ) -> Option<Placement> {
        let at = self.placement(m, size, radii, item.keeps_child_window())?;
        let clips = if item.wants_clips() {
            self.rounded_clips(self.scale)
        } else {
            Rc::from([])
        };
        self.composed.push(Composed {
            item: item.clone(),
            clips,
            at,
        });
        if let Some(split) = &mut self.split {
            split.pending = true;
        }
        Some(at)
    }

    /// Where something of `size` points with `radii`, at `m`, goes in the
    /// window (pixels), or `None` when it is empty or clipped away.
    /// `keeps_child_window`: the item's surface lays out at the scaled
    /// size, so its visual only translates (below).
    fn placement(
        &self,
        m: Mat4,
        size: (f32, f32),
        radii: CornerRadii,
        keeps_child_window: bool,
    ) -> Option<Placement> {
        let s = self.scale;
        let t = m.to_3x2();
        // An embedded surface lays out at the scaled size, so the
        // transform's scale is in its texture, not in the visual: only
        // the translation remains, at the scaled bounds' corner.
        // Axis-aligned affine only (any sign: a flip's bounds are its
        // AABB); rotations and 3D transforms take the generic path
        // below, where the matrix carries them as it does a web view's
        // page and the child window rect is only an approximation.
        let scaled = keeps_child_window
            && m.is_affine()
            && m.m[2][2] == 1.0
            && m.m[0][2] == 0.0
            && m.m[1][2] == 0.0
            && m.m[2][0] == 0.0
            && m.m[2][1] == 0.0
            && t.M12 == 0.0
            && t.M21 == 0.0
            && t.M11 != 0.0
            && t.M22 != 0.0;
        let (fx, fy) = if scaled {
            (t.M11.abs(), t.M22.abs())
        } else {
            (1.0, 1.0)
        };
        // The page's pixels are the view's points times the scale: the
        // linear part stays, the translation is in pixels.
        let mut matrix = Matrix3x2 {
            M31: t.M31 * s,
            M32: t.M32 * s,
            ..t
        };
        if !scaled && t.M11 == 1.0 && t.M22 == 1.0 && t.M12 == 0.0 && t.M21 == 0.0 {
            // Only moved: on whole pixels, so that the page stays
            // sharp. (The scaled branch rounds its corner below.)
            matrix.M31 = matrix.M31.round();
            matrix.M32 = matrix.M32.round();
        }
        if scaled {
            // The scaled bounds' corner: the generic matrix over the
            // unscaled rect (a flip's AABB minimum).
            let bounds =
                crate::compose::map_bounds(&matrix, &rect_f(0.0, 0.0, size.0 * s, size.1 * s));
            matrix = Matrix3x2 {
                M11: 1.0,
                M12: 0.0,
                M21: 0.0,
                M22: 1.0,
                M31: bounds.left.round(),
                M32: bounds.top.round(),
            };
        }
        let c = self.clip_bounds();
        let clip = D2D_RECT_F {
            left: (c.left * s).max(0.0),
            top: (c.top * s).max(0.0),
            right: (c.right * s).min(1.0e7),
            bottom: (c.bottom * s).min(1.0e7),
        };
        let size_px = (
            (size.0 * fx * s).round() as i32,
            (size.1 * fy * s).round() as i32,
        );
        // Radii scale with x: `Placement` carries one radius per
        // corner, circular in pixels, so a non-uniform scale's y
        // radius is approximated by its x one. A flip permutes the
        // corners onto the AABB's.
        let mut radii_px = radii.to_array().map(|r| r.0 * fx * s);
        if scaled && t.M11 < 0.0 {
            radii_px.swap(0, 1);
            radii_px.swap(2, 3);
        }
        if scaled && t.M22 < 0.0 {
            radii_px.swap(0, 3);
            radii_px.swap(1, 2);
        }
        let bounds = if scaled {
            D2D_RECT_F {
                left: matrix.M31,
                top: matrix.M32,
                right: matrix.M31 + size_px.0 as f32,
                bottom: matrix.M32 + size_px.1 as f32,
            }
        } else {
            crate::compose::map_bounds(
                &matrix,
                &rect_f(0.0, 0.0, size_px.0 as f32, size_px.1 as f32),
            )
        };
        if size_px.0 <= 0
            || size_px.1 <= 0
            || crate::compose::is_empty(&crate::compose::intersect(bounds, clip))
        {
            return None;
        }
        Some(Placement {
            matrix,
            size: size_px,
            clip,
            radii: radii_px,
            continuous: radii.continuous,
            alpha: self.alpha,
        })
    }

    /// Something is about to be drawn: after a composed item, the pass
    /// goes on in the next layer (made as needed), with its clips and
    /// layers pushed again there.
    pub(crate) fn realize(&mut self) {
        let Some(split) = &mut self.split else { return };
        if !split.pending {
            return;
        }
        split.pending = false;
        let index = split.layers.len();
        let target = split
            .composition
            .layer_target(self.gfx, index, split.size, self.scale);
        let target = match target {
            Ok(t) => t,
            Err(err) => {
                // Drawn on below the web view instead.
                log::warn!("compose: no layer above the web view: {err}");
                return;
            }
        };
        split.layers.push(self.composed.len());
        // Composition layers above a WebView are premultiplied transparent
        // surfaces, so any open opaque clip layers must switch to preserving
        // alpha before `flatten` re-pushes them on the new target.
        self.opaque_target = false;
        for p in &mut self.pushed {
            if let Pushed::Layer { options, .. } = p
                && *options != D2D1_LAYER_OPTIONS1_NONE
            {
                *options = D2D1_LAYER_OPTIONS1_NONE;
                self.translucent_layers += 1;
            }
        }
        let ended = self.flatten(|dc| {
            // SAFETY: COM calls on the live context between its pushes:
            // the draw into the previous target ends, one into the layer
            // begins.
            unsafe {
                let ended = dc.EndDraw(None, None);
                dc.SetTarget(&target);
                dc.BeginDraw();
                dc.SetTransform(&Matrix3x2::identity());
                dc.Clear(Some(&color_f(Color::TRANSPARENT)));
                ended
            }
        });
        if let (Err(err), Some(split)) = (ended, &mut self.split) {
            split.error.get_or_insert(err);
        }
    }

    /// Runs `f`, which draws a picture rather than the window (a shader's
    /// content): the composed items (web views) it reaches are left out.
    /// Their pages are not in the picture, so they are not placed (hidden,
    /// [`crate::surface::Surface::composed_placed`]) and what follows
    /// starts no layer above them.
    pub(crate) fn uncomposed<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let len = self.composed.len();
        let pending = self.split.as_ref().map(|s| s.pending);
        let r = f(self);
        self.composed.truncate(len);
        if let (Some(split), Some(pending)) = (&mut self.split, pending) {
            split.pending = pending;
        }
        r
    }

    /// Takes the composed items a nested pass reached (in window
    /// coordinates): what follows them goes above them.
    pub(crate) fn adopt_composed(&mut self, mut composed: Vec<Composed>) {
        if composed.is_empty() {
            return;
        }
        self.composed.append(&mut composed);
        if let Some(split) = &mut self.split {
            split.pending = true;
        }
    }

    /// Device-pixel offset for reusable solid fills. A faded brush or a
    /// non-translation needs the original vector path.
    pub(crate) fn fill_phase(&self) -> Option<(f32, f32)> {
        if self.fade != 1.0 || !self.transform.is_pure_translation() {
            return None;
        }
        let phase = |v: f32| {
            let px = v * self.scale;
            px - px.floor()
        };
        let [x, y, ..] = self.transform.m[3];
        Some((phase(x), phase(y)))
    }

    /// The pass's solid brush, set to `color` (faded by the view's
    /// opacity when it is drawn without a layer).
    pub(crate) fn solid(&self, color: Color) -> &ID2D1SolidColorBrush {
        let mut c = color_f(color);
        c.a *= self.fade;
        // SAFETY: a COM call on a live brush.
        unsafe { self.brush.SetColor(&c) };
        &self.brush
    }

    /// Sets the world transform (`m` must be affine: see
    /// [`Mat4::is_affine`]).
    pub(crate) fn set_transform(&mut self, m: Mat4) {
        self.transform = m;
        let t = m.to_3x2();
        // SAFETY: a COM call on the live context.
        unsafe { self.dc.SetTransform(&t) };
    }

    /// Draws what follows at `opacity`.
    pub(crate) fn push_opacity(&mut self, opacity: f32) {
        self.push_layer(opacity, None, None, INFINITE, true, None);
    }

    /// Draws what follows at `opacity`, all of it inside `bounds` (current
    /// coordinates): Direct2D sizes the layer's surface to them, where an
    /// unbounded layer takes the whole clip (the window's, often).
    pub(crate) fn push_opacity_within(&mut self, opacity: f32, bounds: D2D_RECT_F) {
        self.push_layer(opacity, None, None, bounds, true, None);
    }

    /// Clips what follows to `geometry` (in the current coordinates), its
    /// content inside `bounds` (the same coordinates): the layer's
    /// surface, and an opaque clip's background copy, covers them only.
    pub(crate) fn push_clip_geometry(&mut self, geometry: &ID2D1Geometry, bounds: D2D_RECT_F) {
        self.push_layer(1.0, Some(geometry.clone()), None, bounds, true, None);
    }

    /// [`Self::push_clip_geometry`] for a rounded rectangle of `radii`:
    /// placements of composed items inside it carry its corners
    /// ([`crate::compose::Placement`]).
    fn push_clip_rounded_geometry(
        &mut self,
        geometry: &ID2D1Geometry,
        bounds: D2D_RECT_F,
        radii: CornerRadii,
        text: bool,
    ) {
        self.push_layer(
            1.0,
            Some(geometry.clone()),
            None,
            bounds,
            text,
            Some((bounds, radii)),
        );
    }

    /// Clips what follows to `geometry` as [`Self::push_clip_geometry`],
    /// for clipped drawing that holds no text (fills, borders, images):
    /// the background copy that keeps text as on the window buys nothing then.
    pub(crate) fn push_clip_shapes(&mut self, geometry: &ID2D1Geometry, bounds: D2D_RECT_F) {
        self.push_layer(1.0, Some(geometry.clone()), None, bounds, false, None);
    }

    /// Draws what follows with its alpha multiplied by `brush`'s (in the
    /// current coordinates), clipped to `geometry` when given, its content
    /// inside `bounds`: a view's `maskImage`.
    pub(crate) fn push_mask(
        &mut self,
        brush: &ID2D1Brush,
        geometry: Option<ID2D1Geometry>,
        bounds: D2D_RECT_F,
    ) {
        self.push_layer(1.0, geometry, Some(brush.clone()), bounds, true, None);
    }

    /// Pushes a layer of `opacity` masked by `mask` and by the alpha of
    /// `brush`, its content inside `bounds` (current coordinates); `text`
    /// whether the content may hold text worth keeping as on the window.
    fn push_layer(
        &mut self,
        opacity: f32,
        mask: Option<ID2D1Geometry>,
        brush: Option<ID2D1Brush>,
        bounds: D2D_RECT_F,
        text: bool,
        rounded: Option<(D2D_RECT_F, CornerRadii)>,
    ) {
        // On an opaque target with no open alpha-preserving layers, an opaque
        // geometric clip layer (rounded corners, multi-rect partial frames) can
        // initialize from the background and ignore alpha so Direct2D draws
        // text as on the window, not with its alpha-layer text antialiasing.
        // A layer with an opacity brush fades what it holds: never opaque.
        let opaque_clip = text
            && opacity >= 1.0
            && mask.is_some()
            && brush.is_none()
            && self.opaque_target
            && self.translucent_layers == 0;
        let options = if opaque_clip {
            D2D1_LAYER_OPTIONS1_INITIALIZE_FROM_BACKGROUND | D2D1_LAYER_OPTIONS1_IGNORE_ALPHA
        } else {
            self.translucent_layers += 1;
            D2D1_LAYER_OPTIONS1_NONE
        };
        self.push_layer_raw(opacity, mask.as_ref(), brush.as_ref(), &bounds, options);
        let transform = self.dc_transform();
        let world_bounds = mask.as_ref().and_then(|m| {
            // SAFETY: a COM call on a live geometry, computed once per push.
            unsafe { m.GetBounds(Some(&transform)) }.ok()
        });
        self.pushed.push(Pushed::Layer {
            transform,
            opacity,
            mask,
            brush,
            world_bounds,
            bounds,
            options,
            rounded,
        });
        self.push_gen += 1;
    }

    fn push_layer_raw(
        &self,
        opacity: f32,
        mask: Option<&ID2D1Geometry>,
        brush: Option<&ID2D1Brush>,
        bounds: &D2D_RECT_F,
        options: D2D1_LAYER_OPTIONS1,
    ) {
        let mut params = D2D1_LAYER_PARAMETERS1 {
            contentBounds: *bounds,
            geometricMask: std::mem::ManuallyDrop::new(mask.cloned()),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: Matrix3x2::identity(),
            opacity,
            opacityBrush: std::mem::ManuallyDrop::new(brush.cloned()),
            layerOptions: options,
        };
        // SAFETY: valid parameters; popped by `pop`.
        unsafe { self.dc.PushLayer(&params, None) };
        // The parameters own a reference to the mask and the brush: release
        // them.
        // SAFETY: the fields are not used afterwards.
        unsafe {
            std::mem::ManuallyDrop::drop(&mut params.geometricMask);
            std::mem::ManuallyDrop::drop(&mut params.opacityBrush);
        }
    }

    /// The context's current transform.
    fn dc_transform(&self) -> Matrix3x2 {
        let mut t = Matrix3x2::identity();
        // SAFETY: a COM call on the live context writing to a local.
        unsafe { self.dc.GetTransform(&mut t) };
        t
    }

    /// Pops every layer and clip pushed so far, runs `between` (what was
    /// drawn into the layers is in the target then: to read what lies
    /// behind a view, [`crate::decor`]) and pushes them again as they
    /// were. Exact for clips; a translucent layer splits in two (what is
    /// drawn before and after no longer composites as one group).
    pub(crate) fn flatten<R>(&mut self, between: impl FnOnce(&ID2D1DeviceContext) -> R) -> R {
        for p in self.pushed.iter().rev() {
            match p {
                // SAFETY: matches the push.
                Pushed::Layer { .. } => unsafe { self.dc.PopLayer() },
                // SAFETY: as above.
                Pushed::Clip { .. } => unsafe { self.dc.PopAxisAlignedClip() },
            }
        }
        let out = between(self.dc);
        let current = self.dc_transform();
        for p in &self.pushed {
            match p {
                Pushed::Layer {
                    transform,
                    opacity,
                    mask,
                    brush,
                    bounds,
                    options,
                    ..
                } => {
                    // SAFETY: a COM call on the live context.
                    unsafe { self.dc.SetTransform(transform) };
                    self.push_layer_raw(*opacity, mask.as_ref(), brush.as_ref(), bounds, *options);
                }
                Pushed::Clip {
                    transform, rect, ..
                } => {
                    // SAFETY: COM calls on the live context; popped by
                    // `pop`.
                    unsafe {
                        self.dc.SetTransform(transform);
                        self.dc
                            .PushAxisAlignedClip(rect, D2D1_ANTIALIAS_MODE_ALIASED);
                    }
                }
            }
        }
        // SAFETY: a COM call on the live context.
        unsafe { self.dc.SetTransform(&current) };
        out
    }

    /// Clips what follows to the rectangle (current coordinates). Exact
    /// when the transform keeps rectangles axis-aligned; otherwise a
    /// geometric layer.
    pub(crate) fn push_clip_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.push_clip_inner(x, y, w, h, None);
    }

    fn push_clip_inner(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rounded: Option<(D2D_RECT_F, CornerRadii)>,
    ) {
        let t = self.transform.to_3x2();
        if t.M12 == 0.0 && t.M21 == 0.0 {
            // Snapped to pixels when the edges fall on them, as UIKit's
            // `masksToBounds` of a pixel-aligned layer.
            let rect = rect_f(x, y, w, h);
            // SAFETY: popped by `pop`.
            unsafe {
                self.dc
                    .PushAxisAlignedClip(&rect, D2D1_ANTIALIAS_MODE_ALIASED)
            };
            let transform = self.dc_transform();
            let world_bounds = crate::compose::map_bounds(&transform, &rect);
            self.pushed.push(Pushed::Clip {
                transform,
                rect,
                world_bounds,
                rounded,
            });
            self.push_gen += 1;
        } else if let Some(g) =
            self.rounded_geometry(crate::geom::rect(x, y, w, h), CornerRadii::default())
        {
            self.push_clip_geometry(&g, rect_f(x, y, w, h));
        } else {
            self.push_opacity(1.0);
        }
    }

    /// Clips what follows to the rounded rectangle `rect` with `radii`
    /// (clockwise from the top left).
    pub(crate) fn push_clip_rounded(&mut self, rect: Bounds<Points>, radii: CornerRadii) {
        self.clip_rounded(rect, radii, true);
    }

    /// [`Self::push_clip_rounded`] for content without text
    /// ([`Self::push_clip_shapes`]).
    pub(crate) fn push_clip_rounded_shapes(&mut self, rect: Bounds<Points>, radii: CornerRadii) {
        self.clip_rounded(rect, radii, false);
    }

    /// True when every partial-frame damage rectangle meeting `rect` stays
    /// away from the curved corners (and any fractional straight edges) so an
    /// axis-aligned clip matches a rounded geometry layer pixel-for-pixel.
    fn damage_inside_rounded_interior(&self, rect: Bounds<Points>, radii: CornerRadii) -> bool {
        #[cfg(test)]
        if crate::decor::probe::WHOLE.get() {
            return false;
        }
        if !self.opaque_target || self.translucent_layers > 0 {
            return false;
        }
        let Some(damage) = &self.damage else {
            return false;
        };
        if !self.transform.is_pure_translation() {
            return false;
        }
        let (w, h) = (rect.size.width.0, rect.size.height.0);
        if w <= 0.0 || h <= 0.0 {
            return false;
        }
        let scale = self.scale.max(1.0);
        let px = 1.0 / scale;
        let x = self.transform.m[3][0] + rect.origin.x.0;
        let y = self.transform.m[3][1] + rect.origin.y.0;
        let full = rect_f(x, y, w, h);

        let fitted = radii.fit(rect.size);
        let smooth = if fitted.continuous {
            1.0 + nsh_core::shape::SMOOTHING as f32
        } else {
            1.0
        };
        let [tl, tr, br, bl] = fitted.to_array().map(|r| r.0 * smooth);

        let whole_px = |v: f32| (v * scale - (v * scale).round()).abs() < 1e-4;
        let whole_left = whole_px(x);
        let whole_right = whole_px(x + w);
        let whole_top = whole_px(y);
        let whole_bottom = whole_px(y + h);

        for a in damage {
            let Some(d) = intersection(a, &full) else {
                continue;
            };
            if (!whole_left && d.left < x + px)
                || (!whole_right && d.right > x + w - px)
                || (!whole_top && d.top < y + px)
                || (!whole_bottom && d.bottom > y + h - px)
            {
                return false;
            }
            if (tl > 0.0 && d.left < x + tl + px && d.top < y + tl + px)
                || (tr > 0.0 && d.right > x + w - tr - px && d.top < y + tr + px)
                || (br > 0.0 && d.right > x + w - br - px && d.bottom > y + h - br - px)
                || (bl > 0.0 && d.left < x + bl + px && d.bottom > y + h - bl - px)
            {
                return false;
            }
        }
        true
    }

    /// [`Self::push_clip_rounded`], `text` as in [`Self::push_clip_shapes`].
    fn clip_rounded(&mut self, rect: Bounds<Points>, radii: CornerRadii, text: bool) {
        if radii.is_zero() {
            return self.push_clip_rect(
                rect.origin.x.0,
                rect.origin.y.0,
                rect.size.width.0,
                rect.size.height.0,
            );
        }
        if self.damage_inside_rounded_interior(rect, radii) {
            // The rect clip draws the same pixels this frame, but a
            // composed item inside still needs the corners recorded.
            let bounds = rect_f(
                rect.origin.x.0,
                rect.origin.y.0,
                rect.size.width.0,
                rect.size.height.0,
            );
            return self.push_clip_inner(
                rect.origin.x.0,
                rect.origin.y.0,
                rect.size.width.0,
                rect.size.height.0,
                Some((bounds, radii)),
            );
        }
        let bounds = rect_f(
            rect.origin.x.0,
            rect.origin.y.0,
            rect.size.width.0,
            rect.size.height.0,
        );
        match self.rounded_geometry(rect, radii) {
            Some(g) => {
                #[cfg(test)]
                ROUNDED_LAYERS.with(|n| n.set(n.get() + 1));
                self.push_clip_rounded_geometry(&g, bounds, radii, text);
            }
            None => self.push_clip_rect(
                rect.origin.x.0,
                rect.origin.y.0,
                rect.size.width.0,
                rect.size.height.0,
            ),
        }
    }

    /// Pops the last push.
    pub(crate) fn pop(&mut self) {
        self.push_gen += 1;
        match self.pushed.pop() {
            Some(Pushed::Layer { options, .. }) => {
                if options == D2D1_LAYER_OPTIONS1_NONE {
                    self.translucent_layers = self.translucent_layers.saturating_sub(1);
                }
                // SAFETY: matches the push.
                unsafe { self.dc.PopLayer() };
            }
            // SAFETY: as above.
            Some(Pushed::Clip { .. }) => unsafe { self.dc.PopAxisAlignedClip() },
            None => log::error!("render: pop without push"),
        }
    }

    /// The rounded rectangle `rect` with corner radii clockwise from the
    /// top left, as a geometry.
    pub(crate) fn rounded_geometry(
        &self,
        rect: Bounds<Points>,
        radii: CornerRadii,
    ) -> Option<ID2D1Geometry> {
        rounded_geometry(self.gfx, rect, radii)
    }
}

/// Maximum cached rounded-rectangle geometries per UI thread.
const MAX_GEOMETRY_CACHE: usize = 512;

/// Number of second-chance random probes before evicting a cached slot.
const GEOMETRY_EVICT_PROBES: usize = 4;

/// Deterministic non-zero xorshift32 seed for bounded cache eviction.
const GEOMETRY_CACHE_RNG_SEED: u32 = 0x9E37_79B9;

/// All coordinates are local to the view. A translated card reuses
/// its clip and rings, even when its brushes or opacity change.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct GeometryKey {
    size: [u32; 2],
    radii: [u32; 4],
    continuous: bool,
    kind: GeometryKind,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum GeometryKind {
    Box { x: u32, y: u32 },
    Border { widths: [u32; 4] },
    Outline { width: u32, offset: u32 },
}

struct GeometryEntry {
    key: GeometryKey,
    geometry: ID2D1Geometry,
    used: bool,
}

struct GeometryCache {
    generation: u64,
    index: FxHashMap<GeometryKey, usize>,
    entries: Vec<GeometryEntry>,
    rng: u32,
    #[cfg(test)]
    hits: u64,
    #[cfg(test)]
    misses: u64,
}

impl GeometryCache {
    fn new() -> Self {
        Self {
            generation: 0,
            index: FxHashMap::default(),
            entries: Vec::new(),
            rng: GEOMETRY_CACHE_RNG_SEED,
            #[cfg(test)]
            hits: 0,
            #[cfg(test)]
            misses: 0,
        }
    }

    fn clear_entries(&mut self) {
        self.index.clear();
        self.entries.clear();
    }

    fn next_slot(&mut self) -> usize {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        (x as usize) % self.entries.len()
    }

    fn get(&mut self, generation: u64, key: &GeometryKey) -> Option<ID2D1Geometry> {
        if self.generation != generation {
            self.clear_entries();
            self.generation = generation;
        }
        if let Some(&slot) = self.index.get(key) {
            let entry = &mut self.entries[slot];
            entry.used = true;
            #[cfg(test)]
            {
                self.hits += 1;
            }
            Some(entry.geometry.clone())
        } else {
            #[cfg(test)]
            {
                self.misses += 1;
            }
            None
        }
    }

    fn insert(&mut self, generation: u64, key: GeometryKey, geometry: ID2D1Geometry) {
        if self.generation != generation {
            self.clear_entries();
            self.generation = generation;
        }
        if let Some(&slot) = self.index.get(&key) {
            self.entries[slot].geometry = geometry;
            self.entries[slot].used = true;
            return;
        }
        if self.entries.len() < MAX_GEOMETRY_CACHE {
            let slot = self.entries.len();
            self.entries.push(GeometryEntry {
                key,
                geometry,
                used: false,
            });
            self.index.insert(key, slot);
            return;
        }
        // Bounded second-chance random eviction: protects recently reused
        // shapes (`used == true`) while avoiding the 0% cyclic-scan thrashing
        // cliff of clear-all / pure LRU at `MAX_GEOMETRY_CACHE + 1`.
        let mut victim = self.next_slot();
        for _ in 0..GEOMETRY_EVICT_PROBES {
            if !self.entries[victim].used {
                break;
            }
            self.entries[victim].used = false;
            victim = self.next_slot();
        }
        let evicted = self.entries[victim].key;
        self.index.remove(&evicted);
        self.entries[victim] = GeometryEntry {
            key,
            geometry,
            used: false,
        };
        self.index.insert(key, victim);
    }
}

thread_local! {
    static ROUNDED_GEOMETRIES: RefCell<GeometryCache> = RefCell::new(GeometryCache::new());
}

/// Drops all cached rounded-rectangle geometries (on device loss).
pub(crate) fn clear_geometry_cache() {
    let _ = ROUNDED_GEOMETRIES.try_with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.index.clear();
        cache.index.shrink_to_fit();
        cache.entries.clear();
        cache.entries.shrink_to_fit();
        cache.rng = GEOMETRY_CACHE_RNG_SEED;
        #[cfg(test)]
        {
            cache.hits = 0;
            cache.misses = 0;
        }
    });
}

#[cfg(test)]
pub(crate) fn rounded_geometry_cache_len() -> usize {
    ROUNDED_GEOMETRIES.with(|cell| {
        let cache = cell.borrow();
        debug_assert_eq!(cache.index.len(), cache.entries.len());
        cache.entries.len()
    })
}

#[cfg(test)]
pub(crate) fn rounded_geometry_cache_stats() -> (u64, u64) {
    ROUNDED_GEOMETRIES.with(|cell| {
        let cache = cell.borrow();
        (cache.hits, cache.misses)
    })
}

#[cfg(test)]
pub(crate) fn reset_rounded_geometry_cache_stats() {
    ROUNDED_GEOMETRIES.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.hits = 0;
        cache.misses = 0;
    });
}

fn norm_bits(v: f32) -> u32 {
    if v == 0.0 {
        0.0f32.to_bits()
    } else {
        v.to_bits()
    }
}

fn build_rounded_geometry(
    gfx: &Gfx,
    rect: Bounds<Points>,
    radii: CornerRadii,
) -> Option<ID2D1Geometry> {
    if let Some(radius) = crate::decor::uniform_radius(radii) {
        let rr = D2D1_ROUNDED_RECT {
            rect: rect_f(
                rect.origin.x.0,
                rect.origin.y.0,
                rect.size.width.0,
                rect.size.height.0,
            ),
            radiusX: radius,
            radiusY: radius,
        };
        // SAFETY: COM calls on the live factory.
        unsafe { gfx.factory.CreateRoundedRectangleGeometry(&rr) }
            .ok()
            .and_then(|g| g.cast().ok())
    } else {
        crate::decor::rounded_path(&gfx.factory, rect, radii).ok()
    }
}

#[cfg(test)]
thread_local! {
    static ROUNDED_LAYERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn rounded_layers_count() -> usize {
    ROUNDED_LAYERS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn reset_rounded_layers_count() {
    ROUNDED_LAYERS.with(|n| n.set(0));
}

#[cfg(test)]
pub(crate) fn draw_into_for_test(
    surface: &Rc<Surface>,
    gfx: &Gfx,
    target: &ID2D1Bitmap1,
    scale: f32,
) -> windows::core::Result<()> {
    draw_into(surface, gfx, target, scale, false, None, None, None).map(|_| ())
}

/// Offscreen target and double-buffered partial-frame stepper for benchmarks
/// and pixel-equivalence tests outside `render::tests`.
#[cfg(test)]
pub(crate) struct TestFrameHarness {
    gfx: Rc<Gfx>,
    target: ID2D1Bitmap1,
    size: (u32, u32),
    scale: f32,
    last_changed: Option<Vec<RECT>>,
}

#[cfg(test)]
impl TestFrameHarness {
    pub(crate) fn new(size: (u32, u32), scale: f32) -> windows::core::Result<Self> {
        let gfx = gfx::get()?;
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0 * scale,
            dpiY: 96.0 * scale,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let d2d_size = D2D_SIZE_U {
            width: size.0,
            height: size.1,
        };
        // SAFETY: COM call on the live context with matching opaque swap-chain format.
        let target = unsafe { gfx.dc.CreateBitmap(d2d_size, None, 0, &props)? };
        Ok(Self {
            gfx,
            target,
            size,
            scale,
            last_changed: None,
        })
    }

    /// Draws the initial whole frame and drains initial damage.
    pub(crate) fn draw_whole(&mut self, surface: &Rc<Surface>) -> windows::core::Result<()> {
        let _ = surface.take_damage();
        draw_into(
            surface,
            &self.gfx,
            &self.target,
            self.scale,
            false,
            None,
            None,
            None,
        )?;
        self.last_changed = Some(Vec::new());
        Ok(())
    }

    /// Draws one partial frame matching `render::frame`'s two-buffer
    /// `SwapChain::to_draw` dirty-rect union; returns `(drawn_pixels, whole)`.
    /// Mirrors Win32 `WM_PAINT`: skips drawing when no damage was queued.
    pub(crate) fn draw_partial(
        &mut self,
        surface: &Rc<Surface>,
    ) -> windows::core::Result<(u64, bool)> {
        if !surface.has_damage() {
            return Ok((0, false));
        }
        let damage = surface.take_damage();
        let changed = damage.map(|rects| merged(pixel_rects(&rects, self.scale, self.size)));
        if changed.as_ref().is_some_and(Vec::is_empty) && self.last_changed.is_some() {
            return Ok((0, false));
        }
        let changed = changed.filter(|rects| !rects.is_empty());
        let redraw = match (&changed, &self.last_changed) {
            (Some(cur), Some(prev)) => {
                let mut combined = Vec::with_capacity(cur.len() + prev.len());
                combined.extend_from_slice(cur);
                combined.extend_from_slice(prev);
                Some(merged(combined))
            }
            _ => None,
        };
        let areas = redraw.as_deref().map(|rects| dip_rects(rects, self.scale));
        let drawn_px: u64 = match &redraw {
            Some(rects) => rects
                .iter()
                .map(|r| {
                    u64::from((r.right - r.left).max(0) as u32)
                        * u64::from((r.bottom - r.top).max(0) as u32)
                })
                .sum(),
            None => u64::from(self.size.0) * u64::from(self.size.1),
        };
        let whole = areas.is_none();
        draw_into(
            surface,
            &self.gfx,
            &self.target,
            self.scale,
            false,
            None,
            areas.as_deref(),
            None,
        )?;
        self.last_changed = changed.or_else(|| Some(Vec::new()));
        Ok((drawn_px, whole))
    }

    /// Reads back a 1x1 pixel to wait for queued GPU drawing commands.
    pub(crate) fn flush_gpu(&self) -> windows::core::Result<u8> {
        let px = self.read_rect((1, 1))?;
        Ok(px.first().copied().unwrap_or(0))
    }

    /// Reads back the whole target bitmap for exact pixel comparisons.
    pub(crate) fn read_all(&self) -> windows::core::Result<Vec<u8>> {
        self.read_rect(self.size)
    }

    fn read_rect(&self, extent: (u32, u32)) -> windows::core::Result<Vec<u8>> {
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let rect = D2D_RECT_U {
            left: 0,
            top: 0,
            right: extent.0,
            bottom: extent.1,
        };
        // SAFETY: COM calls on live bitmaps; mapped memory is copied before `Unmap`.
        unsafe {
            let cpu = self.gfx.dc.CreateBitmap(
                D2D_SIZE_U {
                    width: extent.0,
                    height: extent.1,
                },
                None,
                0,
                &props,
            )?;
            cpu.CopyFromBitmap(
                Some(&D2D_POINT_2U { x: 0, y: 0 }),
                &self.target,
                Some(&rect),
            )?;
            let mapped = cpu.Map(D2D1_MAP_OPTIONS_READ)?;
            let row_bytes = (extent.0 as usize) * 4;
            let mut out = vec![0u8; row_bytes * (extent.1 as usize)];
            for row in 0..extent.1 as usize {
                let src = mapped.bits.add(row * mapped.pitch as usize);
                std::ptr::copy_nonoverlapping(
                    src,
                    out.as_mut_ptr().add(row * row_bytes),
                    row_bytes,
                );
            }
            cpu.Unmap()?;
            Ok(out)
        }
    }
}

/// The rounded rectangle `rect` with corner radii clockwise from the top
/// left (fitted to the box as CSS fits them, [`CornerRadii::fit`]), as
/// a geometry.
pub(crate) fn rounded_geometry(
    gfx: &Gfx,
    rect: Bounds<Points>,
    radii: CornerRadii,
) -> Option<ID2D1Geometry> {
    let radii = radii.fit(rect.size);
    let kind = GeometryKind::Box {
        x: norm_bits(rect.origin.x.0),
        y: norm_bits(rect.origin.y.0),
    };
    cached_geometry(rect.size, radii, kind, || {
        build_rounded_geometry(gfx, rect, radii)
    })
}

/// The same bounded, device-scoped cache holds single outlines and rings.
/// Build the path outside the borrow, and never cache a failed allocation.
pub(crate) fn cached_geometry(
    size: Size<Points>,
    radii: CornerRadii,
    kind: GeometryKind,
    make: impl FnOnce() -> Option<ID2D1Geometry>,
) -> Option<ID2D1Geometry> {
    let key = GeometryKey {
        size: [norm_bits(size.width.0), norm_bits(size.height.0)],
        radii: radii.to_array().map(|r| norm_bits(r.0)),
        continuous: radii.continuous,
        kind,
    };
    let generation = crate::gfx::generation();
    if let Some(cached) = ROUNDED_GEOMETRIES.with(|cell| cell.borrow_mut().get(generation, &key)) {
        return Some(cached);
    }
    let geometry = make()?;
    ROUNDED_GEOMETRIES.with(|cell| {
        cell.borrow_mut().insert(generation, key, geometry.clone());
    });
    Some(geometry)
}

/// Draws `view` and its subtree; `parent` is the world transform of the
/// parent's coordinates and `origin` where the view goes in them.
pub(crate) fn draw_view(cx: &mut DrawCx<'_>, view: &NshView, parent: Mat4, place: Mat4) {
    draw_view_inner(cx, view, parent, place, false);
}

fn draw_view_inner(
    cx: &mut DrawCx<'_>,
    view: &NshView,
    parent: Mat4,
    place: Mat4,
    flatten_self: bool,
) {
    let state = view.state();
    let opacity = if flatten_self { 1.0 } else { state.opacity() };
    if state.style.hidden || state.concealed || opacity <= 0.0 || draws_nothing(view, &state) {
        drop(state);
        if cx.records {
            view.forget_painted();
        }
        return;
    }
    let local = if flatten_self {
        place
    } else {
        match state.transform() {
            Some(t) => Mat4::mul(&t, &place),
            None => place,
        }
    };
    let world = Mat4::mul(&local, &parent);
    if !flatten_self && crate::decor::backface_away(&state, &world) {
        drop(state);
        if cx.records {
            view.forget_painted();
        }
        return;
    }
    if !world.is_affine() {
        drop(state);
        // Where a projected subtree lands is not kept: all of what is
        // visible stands for it, and its subtree drawn offscreen.
        let area = if cx.window.is_some() {
            cx.visible()
        } else {
            cx.group_area
        };
        if cx.records {
            view.set_painted(area);
        }
        cx.realize();
        let outer = std::mem::replace(&mut cx.group_area, area);
        draw_projected(cx, view, world, opacity);
        cx.group_area = outer;
        return;
    }
    let own = crate::compose::map_bounds(&world.to_3x2(), &own_area(&state));
    let painted = match cx.visible() {
        Some(visible) => intersection(&own, &visible),
        None => cx.group_area,
    };
    if cx.records {
        view.set_painted(painted);
    }
    // Out of sight in the window's pass (outside the window or the clips
    // of the views around it, whichever of them clip): what it paints
    // itself would be clipped away. A subtree that stays inside its box
    // is left out whole; otherwise only the children are drawn, each
    // culled the same way, so a long list in a box that does not clip
    // draws only its rows in sight.
    // A mask clips the subtree to the view's box, as `overflow: hidden` does.
    let masked = crate::decor::masked(&state);
    if cx.window.is_some() && painted.is_none() && !state.has_unclipped_natives() {
        if state.clips()
            || masked
            || crate::shader::effect(&state)
            || view.with_children(<[NshView]>::is_empty)
        {
            drop(state);
            if cx.records {
                view.forget_painted();
            }
            return;
        }
        if opacity >= 1.0 && !crate::decor::layered(&state) {
            drop(state);
            if view.has_motion_cache() {
                motion_cache::drop_motion_cache(cx.surface_key, view);
            }
            draw_children(cx, view, world);
            return;
        }
    }
    // Outside a partial frame's area: a view whose subtree stays inside
    // it (it clips, or has no children) draws nothing there.
    if let Some(damage) = &cx.damage
        && !damage.iter().any(|d| intersects(&own, d))
        && !state.has_unclipped_natives()
        && (state.clips() || masked || view.with_children(<[NshView]>::is_empty))
    {
        return;
    }
    // The mask's brush; a mask that lets nothing through hides it all.
    let mask = if masked {
        match crate::decor::mask_brush(cx, &state) {
            Some(brush) => Some((brush, state.frame.size)),
            None => return,
        }
    } else {
        None
    };
    // Drawn above a web view reached before it, if any.
    cx.realize();
    let layered = crate::decor::layered(&state);
    // A partial frame needs only what it clears: the view's own paint when
    // damage meets it, its children always.
    let paint_own = own_paint_needed(cx, &own, &state, layered);
    // Opacity applies to the view and its subtree as one group. When the
    // view paints a single shape, fading that shape's color is the same
    // and needs no layer.
    let faded = opacity < 1.0 && !layered && paints_one_shape(view, &state);
    // `clipPath`: everything below is drawn inside it, the view's shadows,
    // border and children included.
    let clip_path = state.style.clip_path().cloned();
    let clip_size = state.frame.size;
    drop(state);
    cx.set_transform(world);
    let grouped = opacity < 1.0 && !faded;
    if grouped {
        match drawn_area(view) {
            Some(area) => cx.push_opacity_within(opacity, area),
            None => cx.push_opacity(opacity),
        }
    }
    // Masked after the filters (drawn inside it), as CSS does: the brush's
    // alpha fades all the view draws, and what overflows its box is cut.
    if let Some((brush, size)) = &mask {
        let (w, h) = (size.width.0, size.height.0);
        let geometry =
            cx.rounded_geometry(crate::geom::rect(0.0, 0.0, w, h), CornerRadii::default());
        cx.push_mask(brush, geometry, rect_f(0.0, 0.0, w, h));
    }
    match &clip_path {
        Some(ClipPath::Inset(inset)) => {
            let (rect, radii) = inset.resolve(clip_size);
            cx.push_clip_rounded(rect, radii);
        }
        Some(clip) => crate::decor::push_clip_path(cx, clip, clip_size),
        None => {}
    }
    let (alpha, fade) = (cx.alpha, cx.fade);
    cx.alpha *= opacity;
    if faded {
        cx.fade *= opacity;
    }
    if layered {
        // Filters, a shadow of the content or a blend mode: the view is
        // drawn offscreen and composited as one image.
        let area = drawn_area(view)
            .map(|a| crate::compose::map_bounds(&world.to_3x2(), &a))
            .or_else(|| cx.visible())
            .or(cx.group_area);
        let outer = std::mem::replace(&mut cx.group_area, area);
        crate::decor::draw_layered(cx, view, world);
        cx.group_area = outer;
    } else if !motion_cache::try_draw_cached(
        cx,
        view,
        world,
        own,
        flatten_self,
        layered,
        clip_path.is_some(),
    ) {
        draw_content(cx, view, world, paint_own);
    }
    cx.alpha = alpha;
    cx.fade = fade;
    if clip_path.is_some() {
        cx.pop();
    }
    if mask.is_some() {
        cx.pop();
    }
    if grouped {
        cx.pop();
    }
}

/// Whether this pass must paint what `view` draws itself (its backdrop
/// filter, shadows, background, shader, content, hosted items, scroll
/// indicator and border). A partial frame leaves a view whose own painted
/// area (`own`) no damage meets unpainted: everything it would draw is
/// clipped away. Its children are still traversed ([`draw_content`]), so
/// this is only about the view's own paint.
///
/// Effects that reach beyond a view's own pixels keep the full path:
/// hosted items (drawn above the children), filters and blend modes (drawn
/// offscreen as one image), and shader views (an effect shader draws its
/// children as its content, and a shader reading a backdrop must still
/// read it on the off-damage path: `take_backdrop` hydrates it, and this
/// module cannot ask [`crate::shader::ShaderState`] which inputs it reads).
fn own_paint_needed(cx: &DrawCx<'_>, own: &D2D_RECT_F, state: &ViewState, layered: bool) -> bool {
    let Some(damage) = &cx.damage else {
        return true;
    };
    damage.iter().any(|d| intersects(own, d))
        || state.has_unclipped_natives()
        || layered
        || state.shader.is_some()
}

/// True if `view` (its `state`) and its subtree draw nothing: it has no
/// area, draws nothing outside it (no shadow, outline, filter, shader
/// overflow or hosted item), and its children draw nothing either unless
/// it clips them away. A `display: none` subtree, which the core lays out
/// with no size, is one: it is left out without visiting its views.
fn draws_nothing(view: &NshView, state: &ViewState) -> bool {
    let size = state.frame.size;
    if size.width.0 > 0.0 && size.height.0 > 0.0 {
        return false;
    }
    if !state.natives.is_empty()
        || crate::decor::outset(state) > 0.0
        || crate::shader::overflow(state) > 0.0
    {
        return false;
    }
    state.clips()
        || view.with_children(|children| {
            children.iter().all(|child| {
                let s = child.state();
                s.style.hidden || s.concealed || s.opacity() <= 0.0 || draws_nothing(child, &s)
            })
        })
}

/// True if `view` (its `state`) paints at most one shape, its background
/// color, and nothing else: no children, content, hosted items, border,
/// outline, shadow or effects. Its opacity is then its color's alpha.
fn paints_one_shape(view: &NshView, state: &ViewState) -> bool {
    matches!(state.kind, ViewKind::View)
        && state.text.is_none()
        && state.image.is_none()
        && state.canvas.is_none()
        && state.shader.is_none()
        && state.gpu.is_none()
        && state.input.is_none()
        && state.scroll.is_none()
        && state.natives.is_empty()
        && state.style.effects.is_none()
        && state.style.blend_mode == BlendMode::Normal
        && !state.borders().is_visible()
        && !state.style.outline.is_visible()
        && view.with_children(<[NshView]>::is_empty)
}

/// Where `state`'s own box, decoration, shader overflow and unclipped text
/// paint, in its coordinates (before hosted items or children).
pub(super) fn own_box(state: &ViewState) -> D2D_RECT_F {
    let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);
    // A point more for the antialiased edges.
    let o = crate::decor::outset(state).max(crate::shader::overflow(state)) + 1.0;
    let text = if state.clips() || crate::decor::masked(state) {
        crate::text::TextOverflow::default()
    } else {
        crate::text::paint_overflow(state)
    };
    D2D_RECT_F {
        left: -(o + text.left),
        top: -(o + text.top),
        right: w + o + text.right,
        bottom: h + o + text.bottom,
    }
}

/// Where a view paints itself (not its children), in its coordinates: its
/// bounds, out by its shadows, outline, shader's overflow (an effect's
/// frames reach beyond its box), unclipped text overflow, and the items it
/// hosts.
fn own_area(state: &ViewState) -> D2D_RECT_F {
    let mut area = own_box(state);
    for native in &state.natives {
        let r = native.rect;
        area = crate::view::union(
            &area,
            &rect_f(r.origin.x.0, r.origin.y.0, r.size.width.0, r.size.height.0),
        );
    }
    area
}

/// True when `a` and `b` share some area.
fn intersects(a: &D2D_RECT_F, b: &D2D_RECT_F) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// What `a` and `b` share, if anything.
fn intersection(a: &D2D_RECT_F, b: &D2D_RECT_F) -> Option<D2D_RECT_F> {
    intersects(a, b).then(|| D2D_RECT_F {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    })
}

/// True when the pixel rectangles `a` and `b` share some pixels.
pub(crate) fn overlap(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// The area `view` and its subtree draw in, in its coordinates: its
/// bounds, out by its shadows and outline, with what its children draw
/// unless it clips them. `None` when that is not known: an item it hosts
/// that may draw outside its rectangle
/// ([`crate::view::Hosted::clips_to_bounds`]), a 3D transform below it.
pub(crate) fn drawn_area(view: &NshView) -> Option<D2D_RECT_F> {
    if view.has_motion_cache()
        && let Some(area) = motion_cache::cached_drawn_area(view)
    {
        return Some(area);
    }
    let state = view.state();
    let mut area = own_box(&state);
    // A mask cuts what overflows the box, as a clip does.
    if state.clips() || crate::decor::masked(&state) {
        return Some(area);
    }
    if state.has_unclipped_natives() {
        return None;
    }
    for native in &state.natives {
        let r = native.rect;
        area = crate::view::union(
            &area,
            &rect_f(r.origin.x.0, r.origin.y.0, r.size.width.0, r.size.height.0),
        );
    }
    view.with_children(|children| {
        for child in children {
            let local = {
                let s = child.state();
                if s.style.hidden || s.concealed || s.opacity() <= 0.0 || draws_nothing(child, &s) {
                    continue;
                }
                state.child_matrix(&s)
            };
            if !local.is_affine() {
                return None;
            }
            let a = drawn_area(child)?;
            let b = crate::compose::map_bounds(&local.to_3x2(), &a);
            area = D2D_RECT_F {
                left: area.left.min(b.left),
                top: area.top.min(b.top),
                right: area.right.max(b.right),
                bottom: area.bottom.max(b.bottom),
            };
        }
        Some(area)
    })
}

/// Draws what `view` draws and its subtree at `world` (set on the context):
/// the backdrop filter, shadows and background, the content clipped to the
/// bounds, the children, the hosted items, the scroll indicator, the
/// border and outline. `paint_own` false ([`own_paint_needed`]) skips
/// everything but the backdrop read and the children.
pub(crate) fn draw_content(cx: &mut DrawCx<'_>, view: &NshView, world: Mat4, paint_own: bool) {
    draw_content_inner(cx, view, world, paint_own, false);
}

/// The window rectangle of a composed item that keeps a child window:
/// its placement's axis-aligned bounds. The child's surface lays out
/// at this size; for an axis-aligned transform its visual only
/// translates, so the transform is applied once, by the layout.
fn windowed_rect(at: &Placement) -> RECT {
    let bounds = crate::compose::map_bounds(
        &at.matrix,
        &rect_f(0.0, 0.0, at.size.0 as f32, at.size.1 as f32),
    );
    RECT {
        left: bounds.left.floor() as i32,
        top: bounds.top.floor() as i32,
        right: bounds.right.ceil() as i32,
        bottom: bounds.bottom.ceil() as i32,
    }
}

/// Shared implementation of [`draw_content`]. When `external_frame` is true
/// (an opaque motion-cache capture pass), outer `boxShadow`s, borders, and
/// outlines are omitted here and painted on the outer window context instead.
pub(super) fn draw_content_inner(
    cx: &mut DrawCx<'_>,
    view: &NshView,
    world: Mat4,
    paint_own: bool,
    external_frame: bool,
) {
    #[cfg(test)]
    tests::DRAWN.with(|d| d.set(d.get() + 1));
    // Before anything of the view draws, and before its children: the
    // pixels behind it are what its shader reads as its backdrop.
    crate::shader::take_backdrop(cx, view);
    let state = view.state();
    if paint_own {
        if state.style.windows_backdrop.is_some() && cx.backdrops.is_some() {
            let size = (state.frame.size.width.0, state.frame.size.height.0);
            if let Some(at) = cx.placement(world, size, state.radii(), false)
                && let Some(backdrops) = &mut cx.backdrops
            {
                backdrops.push(at);
            }
        }
        crate::decor::draw_backdrop(cx, view, &state);
        if external_frame {
            crate::decor::draw_background_interior(cx, &state);
        } else {
            crate::decor::draw_background(cx, &state);
        }
        crate::shader::draw(cx, &state);
        crate::gpu_view::draw(cx, &state);
    }
    let clip = state.clips();
    let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);
    // Most views (boxes, rows) have no content of their own: no clip for it.
    let content =
        paint_own && (state.text.is_some() || state.image.is_some() || state.canvas.is_some());
    if clip
        && !content
        && state.style.continuous_corners
        && corner_clip::draw_panel(cx, view, &state, world)
    {
        if paint_own && !external_frame {
            crate::decor::draw_border(cx, &state);
        }
        return;
    }
    if clip {
        // The children are clipped even when nothing of the view draws.
        cx.push_clip_rounded(crate::geom::rect(0.0, 0.0, w, h), state.radii());
    } else if content {
        // The view's own content stays inside it, as a UIKit view's drawing
        // stays in its backing store; text shadows and decorations may reach
        // outside the box (`overflow: hidden` still cuts them above).
        let extra = crate::text::paint_overflow(&state);
        cx.push_clip_rect(
            -extra.left,
            -extra.top,
            w + extra.left + extra.right,
            h + extra.top + extra.bottom,
        );
    }
    if content {
        crate::text::draw(cx, &state);
        crate::image::draw(cx, &state);
        crate::canvas::draw(cx, &state);
    }
    if !clip && content {
        cx.pop();
    }
    // Hosted items keep the full path, so none draw when the own paint is
    // skipped.
    let natives = if paint_own {
        state.natives.clone()
    } else {
        Vec::new()
    };
    let effect = crate::shader::effect(&state);
    drop(state);
    // An effect's children are its shader's content.
    if !effect || !crate::shader::draw_effect(cx, view, world) {
        draw_children(cx, view, world);
    }
    cx.set_transform(world);
    for native in &natives {
        let r = native.rect;
        let m = Mat4::new()
            .translate(r.origin.x.0, r.origin.y.0)
            .then(&world);
        if native.item.composed_in(cx.owner) {
            let radii = {
                let s = view.state();
                if s.clips() {
                    s.radii()
                } else {
                    CornerRadii::default()
                }
            };
            let size = (r.size.width.0, r.size.height.0);
            let placed = cx.compose(&native.item, m, size, radii);
            // A composed item that keeps a child window for its input
            // (an embedded `AppView`, [`crate::native`]) still follows
            // its view with that window, as a windowed item does below.
            if let Some(at) = placed
                && native.item.keeps_child_window()
            {
                let rect = windowed_rect(&at);
                cx.drawn.push((native.item.clone(), rect));
            }
            continue;
        }
        cx.realize();
        cx.set_transform(m);
        native.item.draw(cx, (r.size.width.0, r.size.height.0));
        if let Some((x, y, bw, bh)) = m.bounds(0.0, 0.0, r.size.width.0, r.size.height.0) {
            let s = cx.scale;
            let rect = RECT {
                left: (x * s).round() as i32,
                top: (y * s).round() as i32,
                right: ((x + bw) * s).round() as i32,
                bottom: ((y + bh) * s).round() as i32,
            };
            cx.drawn.push((native.item.clone(), rect));
        }
    }
    let state = view.state();
    let above = paint_own
        && (crate::scroll::indicates(&state)
            || state.borders().is_visible()
            || state.style.outline.is_visible());
    if above {
        // A scroll indicator, a border over a web view.
        cx.realize();
    }
    if paint_own {
        cx.set_transform(world);
        crate::scroll::draw_indicator(cx, view, &state);
    }
    if clip {
        cx.pop();
    }
    if paint_own && !external_frame {
        crate::decor::draw_border(cx, &state);
    }
}

/// Draws the children of `view` (drawn at `world`); each leaves itself
/// out when it is out of sight ([`draw_view`]). A scroll view's content
/// fades at its fading edges ([`crate::scroll::content_fade`]), its
/// built-in bar does not: the mask is pushed around the content only,
/// inside the view's own `maskImage` when it has one.
fn draw_children(cx: &mut DrawCx<'_>, view: &NshView, world: Mat4) {
    let fade = {
        let state = view.state();
        crate::scroll::content_fade(&state)
            .map(|fade| (fade, (state.frame.size.width.0, state.frame.size.height.0)))
    };
    let brush = fade
        .as_ref()
        .and_then(|(fade, _)| crate::decor::fade_brush(cx, fade));
    // Whether the fade's layer is open: around each run of content, closed
    // before chrome pinned over the viewport so it draws in order, unfaded.
    let mut fading = false;
    view.with_children(|children| {
        for child in children {
            if let (Some(brush), Some((_, (w, h)))) = (&brush, &fade) {
                let chrome = crate::scroll::pinned_to_viewport(&view.state(), child.id());
                if chrome && fading {
                    cx.set_transform(world);
                    cx.pop();
                    fading = false;
                } else if !chrome && !fading {
                    cx.set_transform(world);
                    cx.push_mask(brush, None, rect_f(0.0, 0.0, *w, *h));
                    fading = true;
                }
            }
            let place = {
                let s = child.state();
                // An overlay shown beyond its root view is its popup
                // window's to draw, not its window's ([`crate::popup`]):
                // where the window drew it before is drawn again without it
                // (`Damage::view`), and nothing of it is recorded there now.
                if s.props.beyond_root && cx.records {
                    drop(s);
                    child.forget_painted();
                    continue;
                }
                view.state().child_place(s.frame, s.shift)
            };
            draw_view(cx, child, world, place);
        }
    });
    if fading {
        cx.set_transform(world);
        cx.pop();
    }
}

/// Most pixels along a side of a 3D-transformed view's bitmap.
const MAX_PROJECTED: f32 = 8192.0;

/// Draws `view` (with a projective `world` transform) into an offscreen
/// bitmap, then maps the bitmap with Direct2D's perspective transform.
fn draw_projected(cx: &mut DrawCx<'_>, view: &NshView, world: Mat4, opacity: f32) {
    let (w, h, overflow, outset, text) = {
        let s = view.state();
        let text = if s.clips() || crate::decor::masked(&s) {
            crate::text::TextOverflow::default()
        } else {
            crate::text::paint_overflow(&s)
        };
        (
            s.frame.size.width.0,
            s.frame.size.height.0,
            s.overflow,
            crate::decor::outset(&s),
            text,
        )
    };
    // What the subtree covers, in the view's coordinates, with the view's
    // shadows, outline and unclipped text overflow.
    let base = overflow.unwrap_or(crate::geom::rect(0.0, 0.0, w, h));
    let mut bounds = D2D_RECT_F {
        left: base.origin.x.0 - outset - text.left,
        top: base.origin.y.0 - outset - text.top,
        right: base.origin.x.0 + base.size.width.0 + outset + text.right,
        bottom: base.origin.y.0 + base.size.height.0 + outset + text.bottom,
    };
    if let Some(drawn) = drawn_area(view) {
        bounds = crate::view::union(&bounds, &drawn);
    }
    let area = crate::geom::rect(
        bounds.left,
        bounds.top,
        bounds.right - bounds.left,
        bounds.bottom - bounds.top,
    );
    if area.size.width.0 <= 0.0 || area.size.height.0 <= 0.0 {
        return;
    }
    // Drawn at the window's scale, less for a huge subtree (the bitmap's
    // DIPs stay the view's points).
    let scale = cx
        .scale
        .min(MAX_PROJECTED / area.size.width.0)
        .min(MAX_PROJECTED / area.size.height.0);
    let px = (
        (area.size.width.0 * scale).ceil().max(1.0) as u32,
        (area.size.height.0 * scale).ceil().max(1.0) as u32,
    );
    let props = gfx::target_properties(scale, true);
    // SAFETY: a COM call on the live context with valid properties.
    let bitmap = unsafe {
        cx.dc.CreateBitmap(
            D2D_SIZE_U {
                width: px.0,
                height: px.1,
            },
            None,
            0,
            &D2D1_BITMAP_PROPERTIES1 {
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                ..props
            },
        )
    };
    let bitmap = match bitmap {
        Ok(b) => b,
        Err(err) => {
            log::debug!("render: projected view not drawn: {err}");
            return;
        }
    };
    let Ok(image) = bitmap.cast::<ID2D1Image>() else {
        return;
    };
    // The subtree as if untransformed, at the bitmap's origin, drawn by
    // another context: layers pushed on this one stay as they are. Flattening
    // is applied only to this render traversal so the live view tree's
    // projected transform stays intact for `view.to_window()` / IME queries.
    let base = Mat4::new().translate(-area.origin.x.0, -area.origin.y.0);
    let composed = cx.composed.len();
    let drawn = crate::decor::layer::draw_into(cx, &image, scale, true, |inner| {
        draw_view_inner(inner, view, base, Mat4::new(), true);
    });
    // Web views in it were placed in the bitmap's coordinates, not the
    // window's: they are not shown (a visual takes no perspective).
    cx.composed.truncate(composed);
    if !drawn {
        return;
    }
    // The bitmap's DIPs map to the view's coordinates (offset by the
    // area's origin), then through the view's world transform.
    let m = Mat4::new()
        .translate(area.origin.x.0, area.origin.y.0)
        .then(&world);
    let dest = rect_f(0.0, 0.0, area.size.width.0, area.size.height.0);
    let saved = cx.transform;
    // SAFETY: COM calls on the live context and bitmap.
    unsafe {
        cx.dc.SetTransform(&Matrix3x2::identity());
        cx.dc.DrawBitmap(
            &bitmap,
            Some(&dest),
            opacity,
            D2D1_INTERPOLATION_MODE_LINEAR,
            None,
            Some(&m.to_d2d()),
        );
    }
    cx.set_transform(saved);
}

/// Draws with `f` into `target` (a target bitmap of `scale` pixels per
/// point, cleared first) outside the window's pass: a shader transition's
/// picture of its children before a batch changes them. False when drawing
/// failed.
pub(crate) fn draw_offscreen(
    surface: &Rc<Surface>,
    owner: windows::Win32::Foundation::HWND,
    target: &ID2D1Image,
    scale: f32,
    f: impl FnOnce(&mut DrawCx<'_>),
) -> bool {
    let Ok(gfx) = gfx::get() else { return false };
    let params_hwnd = if owner.is_invalid() {
        surface.hwnd()
    } else {
        owner
    };
    crate::decor::layer::with_context(&gfx, |dc| {
        // SAFETY: COM calls on a context nobody else draws with; `EndDraw`
        // follows `BeginDraw`.
        unsafe {
            dc.SetTarget(target);
            dc.SetDpi(96.0 * scale, 96.0 * scale);
            dc.SetTextRenderingParams(crate::text::rendering_params(params_hwnd, scale).as_ref());
            dc.BeginDraw();
            dc.SetTransform(&Matrix3x2::identity());
            dc.Clear(Some(&color_f(Color::TRANSPARENT)));
        }
        match DrawCx::with_dc(&gfx, dc, scale, crate::system::dark(surface), surface.now()) {
            Ok(mut cx) => {
                // Nothing behind it to read, no window to place items in.
                cx.offscreen = true;
                cx.owner = owner;
                cx.backdrop = false;
                f(&mut cx);
            }
            Err(err) => log::debug!("render: offscreen pass not started: {err}"),
        }
        // SAFETY: closes the `BeginDraw` above.
        unsafe { dc.EndDraw(None, None) }.is_ok()
    })
    .unwrap_or(false)
}

/// A bitmap of `size` pixels Direct2D draws into (`scale` pixels per
/// point).
pub(crate) fn target_bitmap(
    dc: &ID2D1DeviceContext,
    size: (u32, u32),
    scale: f32,
) -> windows::core::Result<ID2D1Bitmap1> {
    bitmap(
        dc,
        size,
        scale,
        D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        D2D1_BITMAP_OPTIONS_TARGET,
    )
}

fn bitmap(
    dc: &ID2D1DeviceContext,
    (width, height): (u32, u32),
    scale: f32,
    pixel_format: D2D1_PIXEL_FORMAT,
    options: windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS,
) -> windows::core::Result<ID2D1Bitmap1> {
    // SAFETY: a COM call on the live context.
    unsafe {
        dc.CreateBitmap(
            D2D_SIZE_U { width, height },
            None,
            0,
            &D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: pixel_format,
                dpiX: 96.0 * scale,
                dpiY: 96.0 * scale,
                bitmapOptions: options,
                colorContext: std::mem::ManuallyDrop::new(None),
            },
        )
    }
}

/// The whole of a bitmap of `size` pixels.
#[cfg(feature = "dev")]
pub(crate) fn whole_rect((width, height): (u32, u32)) -> D2D_RECT_U {
    D2D_RECT_U {
        left: 0,
        top: 0,
        right: width,
        bottom: height,
    }
}

/// Reads `rect` of `source` (a bitmap of `dc`'s device) back, its rows
/// packed: premultiplied BGRA.
pub(crate) fn read_back(
    dc: &ID2D1DeviceContext,
    source: &ID2D1Bitmap1,
    rect: D2D_RECT_U,
) -> windows::core::Result<Pixels> {
    let mut once = Readback::default();
    once.read(dc, source, rect)?;
    Ok(once.pixels)
}

/// The bitmaps a picture is drawn into and read back through, and the
/// pixels it is read into: kept while its size, its scale, its pixel format
/// and the device stay, so a picture taken again makes no bitmap and
/// allocates nothing. (Direct2D maps a CPU-readable bitmap only once the
/// copy into it is done: the read waits for the GPU.)
#[derive(Default)]
pub(crate) struct Readback {
    target: Option<(BitmapKey, ID2D1Bitmap1)>,
    read: Option<(ReadKey, ID2D1Bitmap1)>,
    pixels: Pixels,
}

/// What a kept target bitmap was made for: its size in pixels, its scale (an
/// `f32`'s bits) and the device generation ([`gfx::generation`]).
#[derive(Clone, Copy, PartialEq, Eq)]
struct BitmapKey((u32, u32), u32, u64);

/// What a kept CPU-readable staging bitmap was made for: its size in pixels,
/// its DXGI format and Direct2D alpha mode (matching `source` for
/// `CopyFromBitmap`), and the device generation ([`gfx::generation`]).
#[derive(Clone, Copy, PartialEq, Eq)]
struct ReadKey {
    size: (u32, u32),
    format: u32,
    alpha: u32,
    generation: u64,
}

impl Readback {
    /// Its target bitmap: `size` pixels at `scale` pixels per point, made
    /// again for another size or scale, or after a device loss.
    pub(crate) fn target(
        &mut self,
        dc: &ID2D1DeviceContext,
        size: (u32, u32),
        scale: f32,
    ) -> windows::core::Result<ID2D1Bitmap1> {
        let key = BitmapKey(size, scale.to_bits(), gfx::generation());
        if let Some((k, bitmap)) = &self.target
            && *k == key
        {
            return Ok(bitmap.clone());
        }
        let bitmap = target_bitmap(dc, size, scale)?;
        self.target = Some((key, bitmap.clone()));
        Ok(bitmap)
    }

    /// `rect` of `source` (a bitmap of `dc`'s device) read back into its
    /// pixels, rows packed: premultiplied BGRA.
    pub(crate) fn read(
        &mut self,
        dc: &ID2D1DeviceContext,
        source: &ID2D1Bitmap1,
        rect: D2D_RECT_U,
    ) -> windows::core::Result<&Pixels> {
        // SAFETY: a COM query on the live bitmap.
        let pixel_format = unsafe { source.GetPixelFormat() };
        if pixel_format.format != DXGI_FORMAT_B8G8R8A8_UNORM
            || !matches!(
                pixel_format.alphaMode,
                D2D1_ALPHA_MODE_PREMULTIPLIED | D2D1_ALPHA_MODE_IGNORE
            )
        {
            return Err(windows::core::Error::from_hresult(E_INVALIDARG));
        }
        let size = (rect.right - rect.left, rect.bottom - rect.top);
        let key = ReadKey {
            size,
            format: pixel_format.format.0 as u32,
            alpha: pixel_format.alphaMode.0 as u32,
            generation: gfx::generation(),
        };
        let read = match &self.read {
            Some((k, bitmap)) if *k == key => bitmap.clone(),
            _ => {
                let bitmap = bitmap(
                    dc,
                    size,
                    1.0,
                    pixel_format,
                    D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                )?;
                self.read = Some((key, bitmap.clone()));
                bitmap
            }
        };
        let (width, height) = size;
        let data = &mut self.pixels.data;
        data.clear();
        // SAFETY: COM calls on bitmaps of the live device; `pixel_format` is
        // 4-byte-per-pixel `DXGI_FORMAT_B8G8R8A8_UNORM`, and the mapped memory
        // is copied before `Unmap`.
        unsafe {
            read.CopyFromBitmap(Some(&D2D_POINT_2U { x: 0, y: 0 }), source, Some(&rect))?;
            let mapped = read.Map(D2D1_MAP_OPTIONS_READ)?;
            data.reserve((width * height * 4) as usize);
            for row in 0..height {
                let start = mapped.bits.add((row * mapped.pitch) as usize);
                data.extend_from_slice(std::slice::from_raw_parts(start, (width * 4) as usize));
            }
            read.Unmap()?;
        }
        if pixel_format.alphaMode == D2D1_ALPHA_MODE_IGNORE {
            // Opaque targets leave the unused alpha channel undefined (BGRX);
            // normalize to opaque premultiplied BGRA.
            for px in data.as_chunks_mut::<4>().0 {
                px[3] = 255;
            }
        }
        self.pixels.width = width;
        self.pixels.height = height;
        Ok(&self.pixels)
    }
}

/// Outcome of attempting to draw and present a window frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameResult {
    /// Frame presented (or nothing needed drawing).
    Done,
    /// The swap chain has no frame latency token yet; `WM_NSH_PAINT` arrives
    /// when a slot frees up.
    Deferred,
    /// Recoverable device-loss, transient DXGI/D2D error, or invalid partial
    /// dirty-rect present; caller should retry with bounded backoff.
    Retry,
    /// Non-recoverable failure; stop retrying until new damage arrives.
    Failed,
}

/// True when `err` indicates that the Direct3D/Direct2D device was reset or
/// removed and must be torn down and recreated.
pub(crate) fn is_device_lost(err: &windows::core::Error) -> bool {
    matches!(
        err.code(),
        D2DERR_RECREATE_TARGET
            | DXGI_ERROR_DEVICE_REMOVED
            | DXGI_ERROR_DEVICE_RESET
            | DXGI_ERROR_DEVICE_HUNG
            | DXGI_ERROR_DRIVER_INTERNAL_ERROR
    )
}

/// True when `err` is a transient swap-chain or resource error worth retrying
/// with bounded backoff without tearing down the graphics device.
pub(crate) fn is_transient_recoverable(err: &windows::core::Error) -> bool {
    matches!(
        err.code(),
        E_OUTOFMEMORY | DXGI_ERROR_NOT_CURRENTLY_AVAILABLE | DXGI_ERROR_MODE_CHANGE_IN_PROGRESS
    )
}

/// Draws what changed in `surface`, then presents it.
pub(crate) fn frame(surface: &Rc<Surface>) -> FrameResult {
    // Shader and GPU views that came into sight render for the frames
    // after it.
    crate::shader::reveal();
    crate::gpu_view::reveal();
    let gfx = match gfx::get() {
        Ok(gfx) => gfx,
        Err(err) => {
            log::error!("cannot get the graphics device: {err}");
            if is_device_lost(&err) {
                gfx::lost();
                return FrameResult::Retry;
            }
            return if is_transient_recoverable(&err) {
                FrameResult::Retry
            } else {
                FrameResult::Failed
            };
        }
    };
    let hwnd = surface.hwnd();
    if hwnd.is_invalid() {
        return FrameResult::Done;
    }
    let scale = surface.scale();
    let size = surface.pixel_size();
    if size.0 == 0 || size.1 == 0 {
        return FrameResult::Done;
    }
    let mut swap = surface.swap.borrow_mut();
    if swap.as_ref().is_some_and(|s| s.stale()) {
        *swap = None;
    }
    if swap.is_none() {
        let base = surface.base.borrow().clone();
        match gfx::SwapChain::new(&gfx, hwnd, size, base.as_deref()) {
            Ok(s) => *swap = Some(s),
            Err(err) => {
                log::error!("cannot create the swap chain: {err}");
                drop(swap);
                if is_device_lost(&err) {
                    device_lost(surface, Some(hwnd));
                    return FrameResult::Retry;
                }
                return if is_transient_recoverable(&err) {
                    FrameResult::Retry
                } else {
                    FrameResult::Failed
                };
            }
        }
    }
    let Some(chain) = swap.as_mut() else {
        return FrameResult::Done;
    };
    let resized = chain.size != (size.0.max(1), size.1.max(1));
    if let Err(err) = chain.resize(&gfx, size) {
        log::error!("cannot resize the swap chain: {err}");
        *swap = None;
        drop(swap);
        if is_device_lost(&err) {
            device_lost(surface, Some(hwnd));
            return FrameResult::Retry;
        }
        return if is_transient_recoverable(&err) {
            FrameResult::Retry
        } else {
            FrameResult::Failed
        };
    }
    // A window that is resized draws now, once its frame in flight is shown:
    // a resize's frames presented faster than the display shows them would
    // queue up, and the window would trail the pointer by all of them. That
    // wait holds the thread up for a vblank at most, the one exception: the
    // others wait until the compositor has room, so that no window's present
    // holds the thread up for another's vblank. The damage stays.
    let ready = if resized {
        chain.wait_ready()
    } else {
        chain.ready()
    };
    if !ready {
        return FrameResult::Deferred;
    }
    let scale_changed = (surface.target_scale.get() - scale).abs() > f32::EPSILON;
    if scale_changed {
        chain.drop_target();
        surface.target_scale.set(scale);
    }
    let target = match chain.target(&gfx, scale) {
        Ok(t) => t,
        Err(err) => {
            log::error!("cannot get the back buffer: {err}");
            if is_device_lost(&err) {
                *swap = None;
                drop(swap);
                device_lost(surface, Some(hwnd));
                return FrameResult::Retry;
            }
            return if is_transient_recoverable(&err) {
                FrameResult::Retry
            } else {
                FrameResult::Failed
            };
        }
    };
    // Only a window with web views or composed components has a composition:
    // without one the frame is the one swap chain, drawn and presented as
    // always.
    let composition = surface.composition();
    // What changed, in pixels (`None`: everything). A window with a
    // composition, or one whose swap chain / DPI scale just changed, draws
    // whole so stale pre-resize damage rects never clip the frame.
    let damage = surface.take_damage();
    let damage = if resized || scale_changed {
        None
    } else {
        damage
    };
    // So does one that shows backdrops: a frame finds where they go by
    // drawing their views.
    let backdrops = surface
        .base
        .borrow()
        .as_ref()
        .is_some_and(|b| b.has_backdrops());
    let changed = damage
        .filter(|_| composition.is_none() && !backdrops)
        .map(|rects| merged(pixel_rects(&rects, scale, size)));
    // All of it outside the window (an animation scrolled away): the window
    // already shows this frame, and drawing it whole would cost every frame.
    if changed.as_ref().is_some_and(Vec::is_empty) && chain.shows_a_frame() {
        return FrameResult::Done;
    }
    let changed = changed.filter(|rects| !rects.is_empty());
    // Expand `changed` with any backdrop readers in the main root intersecting
    // it so `Present1` presents changed blur/backdrop pixels outside the raw
    // damage rects too, then expand `redraw` so backdrop readers never sample
    // their own earlier output.
    let readers = changed.is_some().then(|| {
        let areas = crate::shader::backdrop_areas_in(surface, &surface.root);
        pixel_rects(&areas, scale, size)
    });
    let changed = changed.map(|rects| {
        let readers = readers.as_deref().unwrap_or(&[]);
        with_backdrops(rects, readers)
    });
    let redraw = chain.to_draw(changed.as_deref()).map(|rects| {
        let readers = readers.as_deref().unwrap_or(&[]);
        with_backdrops(merged(rects), readers)
    });
    let areas = redraw.as_deref().map(|rects| dip_rects(rects, scale));
    let fps = surface.fps();
    let started = fps.as_ref().map(|_| std::time::Instant::now());
    let drawn = draw_into(
        surface,
        &gfx,
        &target,
        scale,
        false,
        composition.as_deref(),
        areas.as_deref(),
        None,
    );
    let painted = started.map(|s| s.elapsed());
    match drawn {
        Ok(drawn) => {
            if let Some(c) = &composition
                && let Err(err) = c.present(drawn.layers.len())
            {
                log::warn!("present failed: {err}");
                drop(swap);
                if is_device_lost(&err) {
                    device_lost(surface, Some(hwnd));
                    return FrameResult::Retry;
                }
                surface.invalidate_damage();
                return if is_transient_recoverable(&err) {
                    FrameResult::Retry
                } else {
                    FrameResult::Failed
                };
            }
            let shown = std::time::Instant::now();
            let was_partial = changed.is_some();
            if let Err(err) = chain.present(changed) {
                log::warn!("present failed: {err}");
                if is_device_lost(&err) {
                    *swap = None;
                    drop(swap);
                    device_lost(surface, Some(hwnd));
                    return FrameResult::Retry;
                }
                drop(swap);
                surface.invalidate_damage();
                if (was_partial && matches!(err.code(), E_INVALIDARG | DXGI_ERROR_INVALID_CALL))
                    || is_transient_recoverable(&err)
                {
                    return FrameResult::Retry;
                }
                return FrameResult::Failed;
            }
            if let (Some(fps), Some(painted)) = (&fps, painted) {
                fps.painted(
                    painted,
                    shown.elapsed(),
                    drawn_share(redraw.as_deref(), size),
                );
            }
            drop(swap);
            surface.items_placed(drawn.items, redraw.as_deref());
            surface.composed_placed(composition.as_deref(), drawn.composed, &drawn.layers);
            if let Some(base) = surface.base.borrow().as_deref() {
                base.backdrops_placed(&drawn.backdrops);
            }
            surface.keep_backdrops(drawn.backdrops);
            FrameResult::Done
        }
        Err(err) if is_device_lost(&err) => {
            *swap = None;
            drop(swap);
            device_lost(surface, Some(hwnd));
            FrameResult::Retry
        }
        Err(err) => {
            log::error!("drawing failed: {err}");
            // The back buffer holds what is not known: drawn whole next.
            drop(swap);
            surface.invalidate_damage();
            if is_transient_recoverable(&err) {
                FrameResult::Retry
            } else {
                FrameResult::Failed
            }
        }
    }
}

/// The share of the window's `size` (pixels) a frame drew: 1 for a whole
/// frame (`None`), else the area of its rectangles (merged; overlaps, if
/// any, counted twice, at most the whole).
/// Pixel rectangles in DIPs.
fn dip_rects(rects: &[RECT], scale: f32) -> Vec<D2D_RECT_F> {
    rects
        .iter()
        .map(|r| D2D_RECT_F {
            left: r.left as f32 / scale,
            top: r.top as f32 / scale,
            right: r.right as f32 / scale,
            bottom: r.bottom as f32 / scale,
        })
        .collect()
}

fn drawn_share(redraw: Option<&[RECT]>, size: (u32, u32)) -> f32 {
    let Some(rects) = redraw else { return 1.0 };
    let window = f64::from(size.0) * f64::from(size.1);
    if window <= 0.0 {
        return 0.0;
    }
    let drawn: f64 = rects
        .iter()
        .map(|r| f64::from(r.right - r.left) * f64::from(r.bottom - r.top))
        .sum();
    (drawn / window).min(1.0) as f32
}

/// Clears `areas` (DIPs, on pixels) of the target to `background`, each
/// under an axis-aligned clip. A clear under the layer that clips several
/// areas clears the layer, which is then blended over the old pixels: with a
/// transparent background (a system backdrop behind the window) what was
/// there stays.
fn clear_areas(dc: &ID2D1DeviceContext, areas: &[D2D_RECT_F], background: &D2D1_COLOR_F) {
    for area in areas {
        // SAFETY: COM calls between BeginDraw and EndDraw; the clip is popped.
        unsafe {
            dc.PushAxisAlignedClip(area, D2D1_ANTIALIAS_MODE_ALIASED);
            dc.Clear(Some(background));
            dc.PopAxisAlignedClip();
        }
    }
}

/// The smallest rectangle covering every one of `rects` (non-empty).
fn union_rect(rects: &[D2D_RECT_F]) -> D2D_RECT_F {
    rects[1..].iter().fold(rects[0], |u, r| D2D_RECT_F {
        left: u.left.min(r.left),
        top: u.top.min(r.top),
        right: u.right.max(r.right),
        bottom: u.bottom.max(r.bottom),
    })
}

/// The union of `rects` as one geometry.
fn rects_geometry(gfx: &Gfx, rects: &[D2D_RECT_F]) -> windows::core::Result<ID2D1Geometry> {
    // SAFETY: COM calls on the live factory.
    unsafe {
        let parts = rects
            .iter()
            .map(|r| {
                gfx.factory
                    .CreateRectangleGeometry(r)
                    .and_then(|g| g.cast())
                    .map(Some)
            })
            .collect::<windows::core::Result<Vec<Option<ID2D1Geometry>>>>()?;
        gfx.factory
            .CreateGeometryGroup(
                windows::Win32::Graphics::Direct2D::Common::D2D1_FILL_MODE_WINDING,
                &parts,
            )?
            .cast()
    }
}

/// Window DIP rectangles as the pixels they touch (rounded out), within
/// the window's `size`.
fn pixel_rects(rects: &[D2D_RECT_F], scale: f32, size: (u32, u32)) -> Vec<RECT> {
    let (w, h) = (size.0 as i32, size.1 as i32);
    rects
        .iter()
        .map(|r| RECT {
            left: ((r.left * scale).floor() as i32).clamp(0, w),
            top: ((r.top * scale).floor() as i32).clamp(0, h),
            right: ((r.right * scale).ceil() as i32).clamp(0, w),
            bottom: ((r.bottom * scale).ceil() as i32).clamp(0, h),
        })
        .filter(|r| r.right > r.left && r.bottom > r.top)
        .collect()
}

/// At most this many areas make a partial frame's clip; more are merged.
const MAX_AREAS: usize = 24;

/// At most this many areas apart are merged pair by pair (each merge
/// weighs every pair); more are first snapped out to a coarser grid.
const MAX_PAIRED: usize = 64;

/// `rects` merged where they overlap or touch (drawn apart, the overlap
/// would be drawn twice), then the cheapest pairs merged until at most
/// [`MAX_AREAS`] are left. Past [`MAX_PAIRED`] areas apart, their edges
/// first move out to a grid that doubles from 16 pixels until few are
/// left: many scattered changes cost a few sorts, and the frame draws near
/// them rather than the box around them all.
fn merged(rects: Vec<RECT>) -> Vec<RECT> {
    let area = |r: &RECT| i64::from(r.right - r.left) * i64::from(r.bottom - r.top);
    let mut rects = coalesced(rects);
    let mut cell = 16;
    while rects.len() > MAX_PAIRED {
        let bounds = rects[1..].iter().fold(rects[0], |u, r| bounding(&u, r));
        rects = coalesced(rects.iter().map(|r| snapped(r, cell, &bounds)).collect());
        cell *= 2;
    }
    if rects.len() > MAX_AREAS {
        while rects.len() > MAX_AREAS {
            // The pair whose union adds the fewest pixels to the two.
            let mut best = (0, 1, i64::MAX);
            for i in 0..rects.len() {
                for j in i + 1..rects.len() {
                    let growth =
                        area(&bounding(&rects[i], &rects[j])) - area(&rects[i]) - area(&rects[j]);
                    if growth < best.2 {
                        best = (i, j, growth);
                    }
                }
            }
            let (i, j, _) = best;
            rects[i] = bounding(&rects[i], &rects[j]);
            rects.swap_remove(j);
        }
        // The box around a pair may meet others.
        rects = coalesced(rects);
    }
    rects
}

/// `rects` with every two that overlap or touch replaced by the box around
/// both, until none do (a rectangle inside another, or the same one twice,
/// is gone). One sweep from left to right per pass: the boxes reaching the
/// sweep line touch none of each other, so they lie apart along it, top to
/// bottom, and a rectangle meets a run of them. A box that grew may meet
/// one the sweep already left behind: the next pass joins them, and a pass
/// that joins nothing is the last.
fn coalesced(mut rects: Vec<RECT>) -> Vec<RECT> {
    let mut done = Vec::with_capacity(rects.len());
    let mut open: Vec<RECT> = Vec::new();
    loop {
        let count = rects.len();
        rects.sort_unstable_by_key(|r| r.left);
        for r in rects.drain(..) {
            // Left of the sweep line: they touch nothing after it.
            done.extend(open.extract_if(.., |o| o.right < r.left));
            let first = open.partition_point(|o| o.bottom < r.top);
            let end = open.partition_point(|o| o.top <= r.bottom);
            let joined = open.drain(first..end).fold(r, |u, o| bounding(&u, &o));
            open.insert(first, joined);
        }
        done.append(&mut open);
        if done.len() == count {
            return done;
        }
        // The next pass sweeps what this one left, in the same buffers.
        std::mem::swap(&mut rects, &mut done);
    }
}

/// `r` with its edges moved out to multiples of `cell` (pixels), within
/// `bounds` (around `r`).
fn snapped(r: &RECT, cell: i32, bounds: &RECT) -> RECT {
    let down = |v: i32| v.div_euclid(cell) * cell;
    RECT {
        left: down(r.left).max(bounds.left),
        top: down(r.top).max(bounds.top),
        right: (down(r.right - 1) + cell).min(bounds.right),
        bottom: (down(r.bottom - 1) + cell).min(bounds.bottom),
    }
}

/// The box around `a` and `b`.
fn bounding(a: &RECT, b: &RECT) -> RECT {
    RECT {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}

/// `rects` (what a partial frame draws, in pixels) with every reader's
/// area (where a shader reads what is behind it) that they meet, merged,
/// again until they meet no more: outside the rectangles the back buffer
/// still holds an earlier frame, the reader's own output of it included.
fn with_backdrops(mut rects: Vec<RECT>, readers: &[RECT]) -> Vec<RECT> {
    let mut added = vec![false; readers.len()];
    loop {
        let mut grew = false;
        for (reader, done) in readers.iter().zip(added.iter_mut()) {
            if !*done && rects.iter().any(|r| overlap(r, reader)) {
                rects.push(*reader);
                *done = true;
                grew = true;
            }
        }
        if !grew {
            return rects;
        }
        // A merge draws the box around what it joins, which may meet a
        // reader none of its parts met.
        rects = merged(rects);
    }
}

fn device_lost(surface: &Rc<Surface>, origin_hwnd: Option<HWND>) {
    #[cfg(test)]
    let _handling = crate::surface::HandlingDeviceLoss::enter();
    // The pages and dialogs changing through a shader drew with the lost
    // device: they end at once.
    crate::navigation::device_lost(surface);
    if let Ok(mut swap) = surface.swap.try_borrow_mut() {
        *swap = None;
    }
    if let Some(c) = surface.composition() {
        c.device_lost();
    }
    if let Some(base) = surface.base.borrow().clone()
        && surface.composition().is_none_or(|c| !Rc::ptr_eq(&base, &c))
    {
        base.device_lost();
    }
    gfx::lost();
    // Surfaces nested in this surface's composition drew on the lost
    // device too.
    for child in surface.nested_children() {
        child.note_nested_device_lost();
    }
    // The popups of overlays shown beyond their windows showed frames of the lost device: drawn
    // again with the frame `invalidate` asks for (their swap chains are
    // stale now, made anew).
    crate::popup::device_lost(surface);
    if origin_hwnd == Some(surface.hwnd()) {
        surface.invalidate_damage();
    } else {
        surface.invalidate_after_device_lost();
    }
    crate::app_window::device_lost(surface, origin_hwnd);
}

/// What a pass drew besides pixels.
pub(crate) struct Drawn {
    /// The hosted items drawn and their window rectangles.
    items: Vec<(Rc<dyn Hosted>, RECT)>,
    /// The composed items (web views) and where they go.
    composed: Vec<Composed>,
    /// The layers drawn: how many composed items are below each.
    layers: Vec<usize>,
    /// Where the backdrop views drawn go.
    backdrops: Vec<Placement>,
}

/// A window of the app's own as its frame draws it
/// ([`crate::app_window`]).
pub(crate) struct WindowFrame<'a> {
    /// Its root view.
    pub(crate) root: &'a NshView,
    /// Its native window.
    pub(crate) hwnd: windows::Win32::Foundation::HWND,
    /// A see-through window's composition, its swap chain at the bottom.
    pub(crate) base: Option<&'a Composition>,
    /// The composition its web views are in (the base one, or one over
    /// its own swap chain).
    pub(crate) composition: Option<&'a Composition>,
    /// Its swap chain, and the scale of the chain's target.
    pub(crate) swap: &'a RefCell<Option<gfx::SwapChain>>,
    pub(crate) target_scale: &'a std::cell::Cell<f32>,
    /// Its client area in pixels, and its pixels per point.
    pub(crate) size: (u32, u32),
    pub(crate) scale: f32,
    /// The hosted items and the composed items its last frame drew.
    pub(crate) placed: &'a RefCell<Vec<(Rc<dyn Hosted>, RECT)>>,
    pub(crate) composed: &'a RefCell<Vec<Rc<dyn Hosted>>>,
    /// What changed since its last frame.
    pub(crate) damage: &'a crate::surface::Damage,
}

/// Draws what changed in a window of the app's own, then presents it: its web
/// views between the layers of its composition, its hosted items' own
/// windows placed where their views were drawn.
pub(crate) fn window_frame(surface: &Rc<Surface>, frame: WindowFrame<'_>) -> FrameResult {
    crate::shader::reveal();
    crate::gpu_view::reveal();
    let WindowFrame {
        root,
        hwnd,
        base,
        composition,
        swap,
        target_scale,
        size,
        scale,
        placed,
        composed,
        damage,
    } = frame;
    let gfx = match gfx::get() {
        Ok(gfx) => gfx,
        Err(err) => {
            log::error!("cannot get the graphics device: {err}");
            if is_device_lost(&err) {
                gfx::lost();
                return FrameResult::Retry;
            }
            return if is_transient_recoverable(&err) {
                FrameResult::Retry
            } else {
                FrameResult::Failed
            };
        }
    };
    if size.0 == 0 || size.1 == 0 {
        return FrameResult::Done;
    }
    let mut swap = swap.borrow_mut();
    if swap.as_ref().is_some_and(|s| s.stale()) {
        *swap = None;
    }
    if swap.is_none() {
        match gfx::SwapChain::new(&gfx, hwnd, size, base) {
            Ok(s) => *swap = Some(s),
            Err(err) => {
                log::error!("cannot create a window's swap chain: {err}");
                if is_device_lost(&err) {
                    device_lost(surface, Some(hwnd));
                    return FrameResult::Retry;
                }
                return if is_transient_recoverable(&err) {
                    FrameResult::Retry
                } else {
                    FrameResult::Failed
                };
            }
        }
    }
    let Some(chain) = swap.as_mut() else {
        return FrameResult::Done;
    };
    let resized = chain.size != (size.0.max(1), size.1.max(1));
    // Wait for the previous frame before replacing its buffers. If the
    // compositor is busy, the old buffers stay available while we defer.
    let ready = if resized {
        chain.wait_ready()
    } else {
        chain.ready()
    };
    if !ready {
        return FrameResult::Deferred;
    }
    let backdrops = base.is_some_and(Composition::has_backdrops);
    let window = Some((root, size));
    let fps = surface.fps();
    let started = fps.as_ref().map(|_| std::time::Instant::now());
    // A plain window that changed size draws its new frame offscreen first,
    // while its swap chain still shows the last one: `ResizeBuffers` discards
    // that frame at once, so drawing after it leaves the blank new buffer on
    // screen whenever drawing and Present overrun one refresh. Between the
    // resize and Present then only a GPU copy stands.
    let mut prepainted: Option<ID2D1Bitmap1> = None;
    let mut offscreen_drawn: Option<Drawn> = None;
    let mut painted: Option<std::time::Duration> = None;
    if resized && composition.is_none() && !backdrops {
        match resize_target(&gfx, chain, scale, size) {
            Ok(offscreen) => {
                match draw_into(surface, &gfx, &offscreen, scale, false, None, None, window) {
                    Ok(drawn) => {
                        painted = started.map(|s| s.elapsed());
                        offscreen_drawn = Some(drawn);
                        prepainted = Some(offscreen);
                    }
                    Err(err) => {
                        log::warn!("drawing a resized window offscreen failed: {err}");
                    }
                }
            }
            Err(err) => {
                log::warn!("cannot make an offscreen target for a resized window: {err}");
            }
        }
    }
    if let Err(err) = chain.resize(&gfx, size) {
        log::error!("cannot resize a window's swap chain: {err}");
        *swap = None;
        if is_device_lost(&err) {
            device_lost(surface, Some(hwnd));
            return FrameResult::Retry;
        }
        return if is_transient_recoverable(&err) {
            FrameResult::Retry
        } else {
            FrameResult::Failed
        };
    }
    if (target_scale.replace(scale) - scale).abs() > f32::EPSILON {
        chain.drop_target();
    }
    let target = match chain.target(&gfx, scale) {
        Ok(t) => t,
        Err(err) => {
            log::error!("cannot get a window's back buffer: {err}");
            if is_device_lost(&err) {
                *swap = None;
                device_lost(surface, Some(hwnd));
                return FrameResult::Retry;
            }
            return if is_transient_recoverable(&err) {
                FrameResult::Retry
            } else {
                FrameResult::Failed
            };
        }
    };
    // What changed, in pixels (`None`: everything), as the main window's
    // ([`frame`]): a window with web views or backdrops draws whole.
    let changed = damage
        .take_for(root)
        .filter(|_| !resized && composition.is_none() && !backdrops)
        .map(|rects| merged(pixel_rects(&rects, scale, size)));
    if changed.as_ref().is_some_and(Vec::is_empty) && chain.shows_a_frame() {
        return FrameResult::Done;
    }
    let changed = changed.filter(|rects| !rects.is_empty());
    let readers = changed.is_some().then(|| {
        let areas = crate::shader::backdrop_areas_in(surface, root);
        pixel_rects(&areas, scale, size)
    });
    let changed = changed.map(|rects| {
        let readers = readers.as_deref().unwrap_or(&[]);
        with_backdrops(rects, readers)
    });
    let redraw = chain.to_draw(changed.as_deref()).map(|rects| {
        let readers = readers.as_deref().unwrap_or(&[]);
        with_backdrops(merged(rects), readers)
    });
    let areas = redraw.as_deref().map(|rects| dip_rects(rects, scale));
    let drawn = match offscreen_drawn {
        Some(drawn) => match copy_prepainted(
            &gfx,
            &target,
            prepainted
                .as_ref()
                .expect("prepainted frame has its target"),
            scale,
            size,
        ) {
            Ok(()) => Ok(drawn),
            Err(err) => Err(err),
        },
        None => {
            let drawn = draw_into(
                surface,
                &gfx,
                &target,
                scale,
                false,
                composition,
                areas.as_deref(),
                window,
            );
            painted = started.map(|s| s.elapsed());
            drawn
        }
    };
    match drawn {
        Ok(drawn) => {
            if let Some(c) = composition
                && let Err(err) = c.present(drawn.layers.len())
            {
                log::warn!("present failed: {err}");
                if is_device_lost(&err) {
                    *swap = None;
                    drop(swap);
                    device_lost(surface, Some(hwnd));
                    return FrameResult::Retry;
                }
                damage.whole();
                return if is_transient_recoverable(&err) {
                    FrameResult::Retry
                } else {
                    FrameResult::Failed
                };
            }
            let shown = std::time::Instant::now();
            let was_partial = changed.is_some();
            if let Err(err) = chain.present(changed) {
                log::warn!("present failed: {err}");
                if is_device_lost(&err) {
                    *swap = None;
                    drop(swap);
                    device_lost(surface, Some(hwnd));
                    return FrameResult::Retry;
                }
                damage.whole();
                if (was_partial && matches!(err.code(), E_INVALIDARG | DXGI_ERROR_INVALID_CALL))
                    || is_transient_recoverable(&err)
                {
                    return FrameResult::Retry;
                }
                return FrameResult::Failed;
            }
            if let (Some(fps), Some(painted)) = (&fps, painted) {
                fps.painted(
                    painted,
                    shown.elapsed(),
                    drawn_share(redraw.as_deref(), size),
                );
            }
            drop(swap);
            crate::surface::items_placed(hwnd, placed, drawn.items, redraw.as_deref());
            crate::surface::composed_placed(
                hwnd,
                composed,
                composition,
                drawn.composed,
                &drawn.layers,
            );
            if let Some(base) = base {
                base.backdrops_placed(&drawn.backdrops);
            }
            surface.keep_backdrops(drawn.backdrops);
            FrameResult::Done
        }
        Err(err) if is_device_lost(&err) => {
            *swap = None;
            drop(swap);
            device_lost(surface, Some(hwnd));
            FrameResult::Retry
        }
        Err(err) => {
            log::error!("drawing a window failed: {err}");
            // The back buffer holds what is not known: drawn whole next.
            drop(swap);
            damage.whole();
            if is_transient_recoverable(&err) {
                FrameResult::Retry
            } else {
                FrameResult::Failed
            }
        }
    }
}

/// An offscreen bitmap a resized plain window draws its new frame into before
/// its swap chain is resized ([`window_frame`]): the window's target
/// properties, without `CANNOT_DRAW` so the blob can be drawn from again.
fn resize_target(
    gfx: &Gfx,
    chain: &SwapChain,
    scale: f32,
    size: (u32, u32),
) -> windows::core::Result<ID2D1Bitmap1> {
    let props = D2D1_BITMAP_PROPERTIES1 {
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
        ..gfx::target_properties(scale, chain.premultiplied())
    };
    // SAFETY: a COM call on the live context with valid properties.
    unsafe {
        gfx.dc.CreateBitmap(
            D2D_SIZE_U {
                width: size.0.max(1),
                height: size.1.max(1),
            },
            None,
            0,
            &props,
        )
    }
}

/// Copies the frame drawn offscreen at the window's `scale` into the swap
/// chain's new back buffer `target`: the only drawing between
/// `ResizeBuffers` and Present.
fn copy_prepainted(
    gfx: &Gfx,
    target: &ID2D1Bitmap1,
    source: &ID2D1Bitmap1,
    scale: f32,
    size: (u32, u32),
) -> windows::core::Result<()> {
    let dest = rect_f(
        0.0,
        0.0,
        size.0.max(1) as f32 / scale,
        size.1.max(1) as f32 / scale,
    );
    // SAFETY: COM calls between BeginDraw and EndDraw on the live context
    // and target; the target's DPI is the window's scale, so `dest` covers
    // its pixels exactly, and the target is unset before returning.
    unsafe {
        gfx.dc.SetTarget(target);
        gfx.dc.SetDpi(96.0 * scale, 96.0 * scale);
        gfx.dc.BeginDraw();
        gfx.dc.SetTransform(&Matrix3x2::identity());
        gfx.dc.DrawBitmap(
            source,
            Some(&dest),
            1.0,
            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            None,
            None,
        );
        let ended = gfx.dc.EndDraw(None, None);
        gfx.dc.SetTarget(None);
        ended
    }
}

/// RAII guard for a Direct2D `SetTarget` + `BeginDraw` session: ensures
/// `EndDraw` and `SetTarget(None)` always run on early error returns so the
/// swap chain's back buffer is never left pinned to `gfx.dc`.
struct DrawSession<'a> {
    dc: &'a ID2D1DeviceContext,
    gfx: &'a Gfx,
    active: bool,
}

impl<'a> DrawSession<'a> {
    fn begin(
        gfx: &'a Gfx,
        target: &ID2D1Bitmap1,
        scale: f32,
        hwnd: windows::Win32::Foundation::HWND,
        clear: Option<&D2D1_COLOR_F>,
    ) -> (Self, bool) {
        let dc = &gfx.dc;
        // SAFETY: COM calls on the live context and target; `finish` or `Drop`
        // always pairs `BeginDraw` with `EndDraw` and unsets the target.
        let opaque = unsafe {
            dc.SetTarget(target);
            dc.SetDpi(96.0 * scale, 96.0 * scale);
            dc.SetTextRenderingParams(crate::text::rendering_params(hwnd, scale).as_ref());
            dc.BeginDraw();
            dc.SetTransform(&Matrix3x2::identity());
            if let Some(bg) = clear {
                dc.Clear(Some(bg));
            }
            target.GetPixelFormat().alphaMode == D2D1_ALPHA_MODE_IGNORE
        };
        (
            Self {
                dc,
                gfx,
                active: true,
            },
            opaque,
        )
    }

    fn finish(mut self) -> windows::core::Result<()> {
        self.active = false;
        // SAFETY: closes the `BeginDraw` from `begin` and unsets the target so
        // swap chains can be resized later.
        let result = unsafe { self.dc.EndDraw(None, None) };
        crate::shader::signal_drawn(self.gfx);
        // SAFETY: as above.
        unsafe { self.dc.SetTarget(None) };
        result
    }
}

impl Drop for DrawSession<'_> {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            // SAFETY: closes the open `BeginDraw` and unsets the target on
            // early returns so `gfx.dc` is not left mid-draw or pinning a back
            // buffer.
            unsafe {
                let _ = self.dc.EndDraw(None, None);
                self.dc.SetTarget(None);
            }
        }
    }
}

/// The popup window of an overlay shown beyond its window, as its frame
/// draws it ([`crate::popup`]).
pub(crate) struct PopupFrame<'a> {
    /// The overlay's view, in its window's tree.
    pub(crate) view: &'a NshView,
    /// Its popup window.
    pub(crate) hwnd: windows::Win32::Foundation::HWND,
    /// The window's composition, its swap chain at the bottom: see-through
    /// where the overlay draws nothing.
    pub(crate) base: &'a Composition,
    /// Its swap chain, and the scale of the chain's target.
    pub(crate) swap: &'a mut Option<gfx::SwapChain>,
    pub(crate) target_scale: &'a std::cell::Cell<f32>,
    /// The window's size in pixels, and its pixels per point.
    pub(crate) size: (u32, u32),
    pub(crate) scale: f32,
    /// Where the view's frame starts in the window, in points from its top
    /// left: the room left for what it draws outside its frame.
    pub(crate) inset: (f32, f32),
    /// Host window currently painting this popup, if any, so device-lost
    /// recovery feeds into that host's bounded retry schedule.
    pub(crate) origin_hwnd: Option<windows::Win32::Foundation::HWND>,
}

/// What became of a popup's frame ([`popup_frame`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PopupDrawn {
    /// Drawn and presented.
    Shown,
    /// The swap chain has no room yet: it asks for `WM_NSH_PAINT` once it
    /// has, as the main window's ([`frame`]).
    Deferred,
    /// The graphics device was lost and torn down; callers should abort the
    /// current popup pass and schedule a bounded retry.
    DeviceLost,
    /// Nothing was presented (no device or a non-device-lost error): the
    /// next frame tries again.
    Failed,
}

/// Draws an overlay shown beyond its window whole into its popup window,
/// then presents it.
/// Its views keep what their window's pass recorded of them (this pass
/// records nothing): their window leaves them out.
pub(crate) fn popup_frame(surface: &Rc<Surface>, frame: PopupFrame<'_>) -> PopupDrawn {
    crate::shader::reveal();
    crate::gpu_view::reveal();
    let PopupFrame {
        view,
        hwnd,
        base,
        swap,
        target_scale,
        size,
        scale,
        inset,
        origin_hwnd,
    } = frame;
    let Ok(gfx) = gfx::get() else {
        return PopupDrawn::Failed;
    };
    if swap.as_ref().is_some_and(|s| s.stale()) {
        *swap = None;
    }
    if swap.is_none() {
        match gfx::SwapChain::new(&gfx, hwnd, size, Some(base)) {
            Ok(s) => *swap = Some(s),
            Err(err) => {
                log::error!("cannot create an overlay window's swap chain: {err}");
                if is_device_lost(&err) {
                    device_lost(surface, origin_hwnd);
                    return PopupDrawn::DeviceLost;
                }
                return PopupDrawn::Failed;
            }
        }
    }
    let Some(chain) = swap.as_mut() else {
        return PopupDrawn::Failed;
    };
    if !chain.ready() {
        return PopupDrawn::Deferred;
    }
    if let Err(err) = chain.resize(&gfx, size) {
        log::error!("cannot resize an overlay window's swap chain: {err}");
        *swap = None;
        if is_device_lost(&err) {
            device_lost(surface, origin_hwnd);
            return PopupDrawn::DeviceLost;
        }
        return PopupDrawn::Failed;
    }
    if (target_scale.replace(scale) - scale).abs() > f32::EPSILON {
        chain.drop_target();
    }
    let target = match chain.target(&gfx, scale) {
        Ok(t) => t,
        Err(err) => {
            log::error!("cannot get an overlay window's back buffer: {err}");
            if is_device_lost(&err) {
                *swap = None;
                device_lost(surface, origin_hwnd);
                return PopupDrawn::DeviceLost;
            }
            return PopupDrawn::Failed;
        }
    };
    match draw_popup(
        surface,
        &gfx,
        &target,
        hwnd,
        view,
        (scale, size),
        inset,
        true,
    ) {
        Ok(backdrops) => match chain.present(None) {
            Ok(()) => {
                // The system's blur under its `windows={{ backdrop }}`
                // views, as a see-through window's ([`crate::backdrop`]).
                base.backdrops_placed(&backdrops);
                PopupDrawn::Shown
            }
            Err(err) => {
                log::warn!("present failed: {err}");
                if is_device_lost(&err) {
                    *swap = None;
                    device_lost(surface, origin_hwnd);
                    PopupDrawn::DeviceLost
                } else {
                    PopupDrawn::Failed
                }
            }
        },
        Err(err) if is_device_lost(&err) => {
            *swap = None;
            device_lost(surface, origin_hwnd);
            PopupDrawn::DeviceLost
        }
        Err(err) => {
            log::error!("drawing an overlay's window failed: {err}");
            PopupDrawn::Failed
        }
    }
}

/// Draws `view` and its subtree into `target`, cleared to transparent, with
/// its frame's top left at `inset` (points). With `backdrops` (the popup's
/// own window, not a snapshot), returns where its `windows={{ backdrop }}`
/// views went, for the system's blur under them.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_popup(
    surface: &Rc<Surface>,
    gfx: &Gfx,
    target: &ID2D1Bitmap1,
    hwnd: windows::Win32::Foundation::HWND,
    view: &NshView,
    (scale, size): (f32, (u32, u32)),
    inset: (f32, f32),
    backdrops: bool,
) -> windows::core::Result<Vec<Placement>> {
    let _frame = crate::decor::begin_frame();
    let (session, _) =
        DrawSession::begin(gfx, target, scale, hwnd, Some(&color_f(Color::TRANSPARENT)));
    let drawn =
        DrawCx::new(gfx, scale, crate::system::dark(surface), surface.now()).map(|mut cx| {
            // Views outside the window are left out, as in a window's pass.
            cx.window = Some(rect_f(
                0.0,
                0.0,
                size.0 as f32 / scale,
                size.1 as f32 / scale,
            ));
            if backdrops && crate::backdrop::supported() {
                cx.backdrops = Some(Vec::new());
            }
            draw_view(
                &mut cx,
                view,
                Mat4::new(),
                Mat4::new().translate(inset.0, inset.1),
            );
            cx.backdrops.take().unwrap_or_default()
        });
    let ended = session.finish();
    drawn.and_then(|b| ended.map(|()| b))
}

/// Draws the tree into `target` (its DPI set for `scale`), and into the
/// layers of `composition` above its web views.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_into(
    surface: &Rc<Surface>,
    gfx: &Gfx,
    target: &ID2D1Bitmap1,
    scale: f32,
    offscreen: bool,
    composition: Option<&Composition>,
    areas: Option<&[D2D_RECT_F]>,
    window: Option<(&NshView, (u32, u32))>,
) -> windows::core::Result<Drawn> {
    // The decoration bitmaps this pass draws with are the last evicted if
    // the cache overflows mid-frame ([`crate::decor::begin_frame`]).
    let _frame = crate::decor::begin_frame();
    let (window, pixels) = match window {
        Some((root, pixels)) => (Some(root), pixels),
        None => (None, surface.pixel_size()),
    };
    let dc = &gfx.dc;
    let background_color = match window {
        Some(root) => crate::app_window::background(surface, root.id()),
        None => crate::system::window_background(surface),
    };
    let background = color_f(background_color);
    // The window drawn into, for its caption buttons.
    let hwnd = match window {
        Some(root) => crate::app_window::hwnd_of(surface, root.id()).unwrap_or_default(),
        None => surface.hwnd(),
    };
    let (session, opaque_target) = DrawSession::begin(
        gfx,
        target,
        scale,
        hwnd,
        areas.is_none().then_some(&background),
    );
    let mut cx = DrawCx::new(gfx, scale, crate::system::dark(surface), surface.now())?;
    cx.offscreen = offscreen;
    cx.owner = if window.is_none() {
        surface.display_hwnd()
    } else {
        hwnd
    };
    cx.opaque_target = opaque_target;
    cx.surface_key = surface.key();
    cx.whole_change = surface.whole_change();
    cx.window_background =
        (opaque_target && (background_color.0 & 0xff) == 0xff).then_some(background_color);
    // Views record where the window's frame painted them (a window of the
    // app's own draws its root alone, whose views are its own).
    cx.records = !offscreen;
    // A see-through window (it clears to transparent) shows the system's
    // blur under its backdrop views.
    if !offscreen && background.a <= 0.0 && crate::backdrop::supported() {
        cx.backdrops = Some(surface.take_backdrops());
    }
    let (w, h) = match window {
        Some(root) => {
            let size = root.state().frame.size;
            (size.width.0, size.height.0)
        }
        None => surface.size(),
    };
    cx.window = Some(rect_f(0.0, 0.0, w, h));
    cx.split = composition.map(|composition| Split {
        composition,
        size: pixels,
        layers: Vec::new(),
        pending: false,
        error: None,
    });
    let root = window.unwrap_or(&surface.root).clone();
    match areas {
        None => {
            draw_view(&mut cx, &root, Mat4::new(), Mat4::new());
            // The caption buttons, last: in the topmost layer, above web
            // views.
            crate::chrome::draw(surface, hwnd, dc, scale, w);
            if !offscreen {
                surface.draw_fps_panel(gfx, window.map(NshView::id), w);
            }
        }
        // A partial frame: each area cleared and drawn again, the rest of
        // the back buffer kept.
        // A partial frame: the areas cleared and the tree drawn once into
        // them (a clip of their rectangles), the rest of the back buffer
        // kept.
        Some(areas) => {
            cx.set_transform(Mat4::new());
            // Each area is first cleared to the background on the back
            // buffer itself, under an axis-aligned clip, so nothing drawn
            // there before shows under the views drawn again. A `Clear`
            // under the layer that clips several areas would only fill that
            // layer, which is then blended over the back buffer: a
            // background that is not opaque (a transparent window's, over
            // its backdrop) would leave what was there showing.
            clear_areas(dc, areas, &background);
            match areas {
                [a] => cx.push_clip_rect(a.left, a.top, a.right - a.left, a.bottom - a.top),
                _ => {
                    let group = rects_geometry(gfx, areas)?;
                    cx.push_clip_geometry(&group, union_rect(areas));
                }
            }
            cx.clip_skip = 1;
            // SAFETY: a COM call between BeginDraw and EndDraw: clears what
            // the clip leaves.
            unsafe { dc.Clear(Some(&background)) };
            cx.damage = Some(areas.to_vec());
            draw_view(&mut cx, &root, Mat4::new(), Mat4::new());
            crate::chrome::draw(surface, hwnd, dc, scale, w);
            if !offscreen {
                surface.draw_fps_panel(gfx, window.map(NshView::id), w);
            }
            cx.damage = None;
            cx.clip_skip = 0;
            cx.set_transform(Mat4::new());
            cx.pop();
        }
    }
    let items = std::mem::take(&mut cx.drawn);
    let composed = std::mem::take(&mut cx.composed);
    let backdrops = cx.backdrops.take().unwrap_or_default();
    if !cx.filter_readers.is_empty() {
        let mut readers = surface.backdrop_readers.borrow_mut();
        readers.retain(crate::view::WeakView::is_alive);
        for view in cx.filter_readers.drain(..) {
            if !readers.iter().any(|r| r.ptr_eq(&view)) {
                readers.push(view.downgrade());
            }
        }
    } else if !offscreen && !surface.backdrop_readers.borrow().is_empty() {
        surface
            .backdrop_readers
            .borrow_mut()
            .retain(crate::view::WeakView::is_alive);
    }
    let (layers, error) = match cx.split.take() {
        Some(s) => (s.layers, s.error),
        None => (Vec::new(), None),
    };
    drop(cx);
    let result = session.finish();
    if let Some(err) = error {
        return Err(err);
    }
    result.map(|()| Drawn {
        items,
        composed,
        layers,
        backdrops,
    })
}

/// Pixels read back (a snapshot, a shader's picture): BGRA,
/// premultiplied, `width * 4` bytes per row.
#[derive(Default)]
pub(crate) struct Pixels {
    /// Width in pixels.
    pub(crate) width: u32,
    /// Height in pixels.
    pub(crate) height: u32,
    /// The rows.
    pub(crate) data: Vec<u8>,
}

/// Draws the surface offscreen at `scale` and reads the pixels back,
/// whatever covers the window.
#[cfg_attr(not(feature = "dev"), allow(dead_code))]
/// `window`: the root view of a window of the app's own to draw instead of
/// the main window's.
pub(crate) fn snapshot(
    surface: &Rc<Surface>,
    scale: f32,
    window: Option<&NshView>,
) -> windows::core::Result<Pixels> {
    let gfx = gfx::get()?;
    let (w, h) = match window {
        Some(root) => {
            let size = root.state().frame.size;
            (size.width.0, size.height.0)
        }
        None => surface.size(),
    };
    let px = (
        (w * scale).round().max(1.0) as u32,
        (h * scale).round().max(1.0) as u32,
    );
    let target = target_bitmap(&gfx.dc, px, scale)?;
    // Web views are not in it: their pages are composed by the system.
    let window = window.map(|root| (root, px));
    let drawn = draw_into(surface, &gfx, &target, scale, true, None, None, window)?;
    drop(drawn);
    read_back(
        &gfx.dc,
        &target,
        D2D_RECT_U {
            left: 0,
            top: 0,
            right: px.0,
            bottom: px.1,
        },
    )
}

#[cfg(feature = "terminal")]
pub(crate) fn snapshot_into<'a>(
    readback: &'a mut Readback,
    surface: &Rc<Surface>,
    scale: f32,
) -> windows::core::Result<&'a Pixels> {
    let gfx = gfx::get()?;
    let (w, h) = surface.size();
    let px = (
        (w * scale).round().max(1.0) as u32,
        (h * scale).round().max(1.0) as u32,
    );
    let target = readback.target(&gfx.dc, px, scale)?;
    let drawn = draw_into(surface, &gfx, &target, scale, true, None, None, None)?;
    drop(drawn);
    readback.read(
        &gfx.dc,
        &target,
        D2D_RECT_U {
            left: 0,
            top: 0,
            right: px.0,
            bottom: px.1,
        },
    )
}

#[cfg(test)]
mod tests {
    use nsh_core::{BoxShadow, Edges, Effects, NodeId, Point, TransformKind};

    use super::*;
    use crate::geom::rect;

    mod capture;
    mod corners;

    thread_local! {
        /// How many views the passes on this thread drew ([`draw_content`]).
        pub(super) static DRAWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// How many views a whole frame of `surface` draws.
    fn views_drawn(surface: &Rc<Surface>, gfx: &Gfx, size: (u32, u32)) -> usize {
        let back = target(gfx, size);
        DRAWN.with(|d| d.set(0));
        draw_into(surface, gfx, &back, 1.0, false, None, None, None).unwrap();
        DRAWN.with(std::cell::Cell::get)
    }

    fn view(
        parent: Option<&NshView>,
        id: NodeId,
        kind: ViewKind,
        frame: Bounds<Points>,
    ) -> NshView {
        let v = NshView::new(id, kind);
        v.state_mut().frame = frame;
        if let Some(parent) = parent {
            v.insert_before(parent, None);
        }
        v
    }

    /// A 16-point box with a color and rounded corners, as an animated
    /// dot or a highlighted cell.
    fn dot(parent: Option<&NshView>, id: NodeId) -> NshView {
        let v = view(parent, id, ViewKind::View, rect(0.0, 0.0, 16.0, 16.0));
        {
            let mut s = v.state_mut();
            s.style.background_color = Color(0x3366_ccff);
            s.style.border_radius = Points(2.0);
            s.style.opacity = 0.5;
        }
        v
    }

    fn one_shape(v: &NshView) -> bool {
        paints_one_shape(v, &v.state())
    }

    fn area(v: &NshView) -> (f32, f32, f32, f32) {
        let a = drawn_area(v).expect("a known area");
        (a.left, a.top, a.right, a.bottom)
    }

    #[test]
    fn a_box_of_one_color_fades_its_color() {
        let v = dot(None, 2);
        assert!(one_shape(&v));
        v.state_mut().style.borders.widths = Edges::all(Points(1.0));
        v.state_mut().style.borders.colors = [Color::BLACK; 4];
        // The border overlaps the background: only a layer fades both as one.
        assert!(!one_shape(&v));

        let v = dot(None, 6);
        v.state_mut().style.outline.width = Points(2.0);
        v.state_mut().style.outline.color = Color::BLACK;
        assert!(!one_shape(&v));

        let parent = dot(None, 8);
        dot(Some(&parent), 10);
        // Its children are faded with it as one group.
        assert!(!one_shape(&parent));

        let text = view(None, 12, ViewKind::Text, rect(0.0, 0.0, 16.0, 16.0));
        assert!(!one_shape(&text));
    }

    /// A target bitmap of `size` pixels and a way to read it back.
    fn target(gfx: &Gfx, size: (u32, u32)) -> ID2D1Bitmap1 {
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let size = D2D_SIZE_U {
            width: size.0,
            height: size.1,
        };
        // SAFETY: a COM call on the live context.
        unsafe { gfx.dc.CreateBitmap(size, None, 0, &props) }.unwrap()
    }

    fn read(gfx: &Gfx, bitmap: &ID2D1Bitmap1, size: (u32, u32)) -> Vec<u8> {
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        // SAFETY: COM calls on live objects; the mapped rows are copied
        // before `Unmap`.
        unsafe {
            let read = gfx
                .dc
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: size.0,
                        height: size.1,
                    },
                    None,
                    0,
                    &props,
                )
                .unwrap();
            read.CopyFromBitmap(None, bitmap, None).unwrap();
            let mapped = read.Map(D2D1_MAP_OPTIONS_READ).unwrap();
            let mut data = Vec::new();
            for row in 0..size.1 {
                let start = mapped.bits.add((row * mapped.pitch) as usize);
                data.extend_from_slice(std::slice::from_raw_parts(start, (size.0 * 4) as usize));
            }
            read.Unmap().unwrap();
            data
        }
    }

    /// Fails with the first differing BGRA pixel.
    fn assert_same_pixels(
        gfx: &Gfx,
        a: &ID2D1Bitmap1,
        b: &ID2D1Bitmap1,
        size: (u32, u32),
        what: &str,
    ) {
        let (a, b) = (read(gfx, a, size), read(gfx, b, size));
        if a == b {
            return;
        }
        let at = a
            .iter()
            .zip(&b)
            .position(|(x, y)| x != y)
            .expect("they differ");
        let pixel = at / 4;
        let end = (at + 4).min(a.len());
        panic!(
            "{what}: pixels differ first at ({}, {}): {:?} vs {:?}",
            pixel % size.0 as usize,
            pixel / size.0 as usize,
            &a[at..end],
            &b[at..end]
        );
    }

    /// Draws `areas` as a partial frame over `back` (which holds a whole
    /// frame), then renders a fresh whole frame and compares every BGRA
    /// byte with it.
    fn fill_with_damage_and_compare_whole(
        surface: &Rc<Surface>,
        gfx: &Gfx,
        back: &ID2D1Bitmap1,
        size: (u32, u32),
        areas: &[D2D_RECT_F],
    ) {
        draw_into(surface, gfx, back, 1.0, false, None, Some(areas), None).unwrap();
        let fresh = target(gfx, size);
        draw_into(surface, gfx, &fresh, 1.0, false, None, None, None).unwrap();
        assert_same_pixels(gfx, back, &fresh, size, "the partial frame and a whole one");
    }

    /// The areas `surface` reports as changed (window DIPs), after the
    /// first whole frame's damage was taken.
    fn changed_areas(surface: &Surface, size: (u32, u32)) -> Vec<D2D_RECT_F> {
        let damage = surface.take_damage().unwrap_or_else(|| {
            vec![D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: size.0 as f32,
                bottom: size.1 as f32,
            }]
        });
        merged(pixel_rects(&damage, 1.0, size))
            .iter()
            .map(|r| {
                rect_f(
                    r.left as f32,
                    r.top as f32,
                    (r.right - r.left) as f32,
                    (r.bottom - r.top) as f32,
                )
            })
            .collect()
    }

    /// A hosted item painting its rectangle red, drawn above the children.
    struct RedItem;

    impl Hosted for RedItem {
        fn draw(&self, cx: &mut DrawCx<'_>, size: (f32, f32)) {
            // SAFETY: COM calls between BeginDraw and EndDraw.
            unsafe {
                cx.dc.FillRectangle(
                    &rect_f(0.0, 0.0, size.0, size.1),
                    cx.solid(Color(0xff0000ff)),
                );
            }
        }
    }

    #[test]
    fn a_partial_frame_draws_what_a_whole_one_does() {
        let Ok(gfx) = gfx::get() else {
            // No Direct3D device, not even WARP.
            return;
        };
        let size = (240, 140);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        let root = surface.root.clone();
        let boxed = |id, frame, color| {
            let v = view(Some(&root), id, ViewKind::View, frame);
            v.state_mut().style.background_color = Color(color);
            v
        };
        let a = boxed(2, rect(10.0, 10.0, 50.0, 30.0), 0xcc2244ff);
        let b = boxed(4, rect(120.0, 20.0, 40.0, 40.0), 0x2244ccff);
        let effects = Effects {
            box_shadows: vec![BoxShadow {
                blur: Points(12.0),
                color: Color(0x0000_0080),
                ..BoxShadow::default()
            }],
            ..Effects::default()
        };
        b.state_mut().style.effects = Some(std::sync::Arc::new(effects));
        let c = boxed(6, rect(180.0, 90.0, 30.0, 30.0), 0x22cc44ff);
        boxed(8, rect(0.0, 100.0, 240.0, 40.0), 0x88888888);
        let back = target(&gfx, size);
        let whole = |into: &ID2D1Bitmap1| {
            draw_into(&surface, &gfx, into, 1.0, false, None, None, None).unwrap();
        };
        whole(&back);
        assert!(surface.take_damage().is_none(), "the first frame is whole");

        // A move, a new color and a removal.
        a.state_mut().frame = rect(30.0, 70.0, 50.0, 30.0);
        a.moved();
        b.state_mut().style.background_color = Color(0xeeaa22ff);
        b.changed();
        c.unparent();
        let damage = surface.take_damage().expect("the changed views' areas");
        let areas: Vec<D2D_RECT_F> = merged(pixel_rects(&damage, 1.0, size))
            .iter()
            .map(|r| {
                rect_f(
                    r.left as f32,
                    r.top as f32,
                    (r.right - r.left) as f32,
                    (r.bottom - r.top) as f32,
                )
            })
            .collect();
        // Only around what changed: not the whole window.
        let covered: f32 = areas
            .iter()
            .map(|r| (r.right - r.left) * (r.bottom - r.top))
            .sum();
        assert!(covered < (size.0 * size.1) as f32 * 0.6, "{areas:?}");
        draw_into(&surface, &gfx, &back, 1.0, false, None, Some(&areas), None).unwrap();

        let fresh = target(&gfx, size);
        whole(&fresh);
        assert!(read(&gfx, &back, size) == read(&gfx, &fresh, size));
        // Nothing changed since: nothing to draw.
        assert!(surface.take_damage().is_none_or(|d| d.is_empty()));
    }

    /// Clears the areas of an opaque red bitmap to transparent: under the
    /// layer of a clip of several areas (`old_way`) or with [`clear_areas`].
    fn cleared(gfx: &Gfx, size: (u32, u32), areas: &[D2D_RECT_F], old_way: bool) -> Vec<u8> {
        let back = target(gfx, size);
        let transparent = color_f(Color::TRANSPARENT);
        // SAFETY: COM calls on the live context; `EndDraw` follows `BeginDraw`.
        unsafe {
            gfx.dc.SetTarget(&back);
            gfx.dc.BeginDraw();
            gfx.dc.SetTransform(&Matrix3x2::identity());
            gfx.dc.Clear(Some(&color_f(Color(0xff00_00ff))));
            if old_way {
                let mut cx = DrawCx::new(gfx, 1.0, false, 0.0).unwrap();
                cx.push_clip_geometry(&rects_geometry(gfx, areas).unwrap(), union_rect(areas));
                gfx.dc.Clear(Some(&transparent));
                cx.pop();
            } else {
                clear_areas(&gfx.dc, areas, &transparent);
            }
            gfx.dc.EndDraw(None, None).unwrap();
            gfx.dc.SetTarget(None);
        }
        read(gfx, &back, size)
    }

    /// A partial frame of several areas over a transparent background (a
    /// window over Mica or Acrylic) erases what they showed: a view that
    /// left one is not drawn there any more.
    #[test]
    fn several_areas_clear_to_a_transparent_background() {
        let Ok(gfx) = gfx::get() else {
            // No Direct3D device, not even WARP.
            return;
        };
        let size = (40, 40);
        let areas = [rect_f(0.0, 0.0, 10.0, 10.0), rect_f(20.0, 20.0, 10.0, 10.0)];
        let pixel = |data: &[u8], x: usize, y: usize| {
            let at = (y * size.0 as usize + x) * 4;
            data[at..at + 4].to_vec()
        };
        let old = cleared(&gfx, size, &areas, true);
        assert_eq!(
            pixel(&old, 5, 5),
            [0, 0, 255, 255],
            "a clear under the layer keeps the old pixels"
        );
        let new = cleared(&gfx, size, &areas, false);
        assert_eq!(pixel(&new, 5, 5), [0, 0, 0, 0]);
        assert_eq!(pixel(&new, 25, 25), [0, 0, 0, 0]);
        assert_eq!(pixel(&new, 15, 15), [0, 0, 255, 255], "outside the areas");
    }

    /// A subtree taken out from its top and then torn down (an overlay
    /// closing: its host leaves the root, then the views in it leave the
    /// host) is drawn again wherever it was, the shadow of a view inside
    /// it too, though only the host was still in the window when it left.
    #[test]
    fn a_subtree_torn_down_from_its_top_is_drawn_again_where_it_was() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        let size = (240, 160);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        let root = surface.root.clone();
        let host = view(
            Some(&root),
            2,
            ViewKind::View,
            rect(60.0, 40.0, 100.0, 60.0),
        );
        let menu = view(Some(&host), 4, ViewKind::View, rect(0.0, 0.0, 100.0, 60.0));
        menu.state_mut().style.background_color = Color(0x2244ccff);
        menu.state_mut().style.effects = Some(std::sync::Arc::new(Effects {
            box_shadows: vec![BoxShadow {
                blur: Points(16.0),
                offset_y: Points(8.0),
                color: Color(0x0000_00cc),
                ..BoxShadow::default()
            }],
            ..Effects::default()
        }));
        let back = target(&gfx, size);
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        let _ = surface.take_damage();

        host.unparent();
        menu.unparent();
        let areas = changed_areas(&surface, size);
        fill_with_damage_and_compare_whole(&surface, &gfx, &back, size, &areas);
    }

    /// A see-through window (a system backdrop behind it) clears to
    /// transparent: a partial frame of two areas apart must replace what
    /// was in them, not draw its translucent views over it.
    #[test]
    fn a_partial_frame_of_a_transparent_window_replaces_its_areas() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        let app = crate::app::AppView::new(
            None,
            crate::app::AppOptions {
                size: (240, 140),
                transparent: true,
                skip_taskbar: true,
                ..Default::default()
            },
        )
        .unwrap();
        let surface = app.surface().clone();
        assert!(surface.transparent());
        let size = (240, 140);
        surface.resized(size, 1.0);
        let root = surface.root.clone();
        let boxed = |id, frame, color| {
            let v = view(Some(&root), id, ViewKind::View, frame);
            v.state_mut().style.background_color = Color(color);
            v
        };
        // Translucent, as a glass ground over the backdrop.
        let a = boxed(2, rect(10.0, 10.0, 50.0, 30.0), 0x2244cc80);
        let b = boxed(4, rect(170.0, 90.0, 50.0, 30.0), 0xcc224480);
        let back = target(&gfx, size);
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        let _ = surface.take_damage();

        a.state_mut().style.background_color = Color(0x22cc4440);
        a.changed();
        b.state_mut().style.background_color = Color(0x88888840);
        b.changed();
        let areas = changed_areas(&surface, size);
        assert_eq!(areas.len(), 2, "two areas apart: {areas:?}");
        fill_with_damage_and_compare_whole(&surface, &gfx, &back, size, &areas);
        // SAFETY: the test's own window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    /// A see-through window's pass finds its `windows={{ backdrop }}`
    /// views and where they go; an opaque window's draws the same view
    /// with none ([`crate::backdrop`]).
    #[test]
    fn a_see_through_windows_pass_finds_its_backdrop_views() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        let size = (240, 140);
        let backdrops = |transparent| {
            let app = crate::app::AppView::new(
                None,
                crate::app::AppOptions {
                    size: (240, 140),
                    transparent,
                    skip_taskbar: true,
                    ..Default::default()
                },
            )
            .unwrap();
            let surface = app.surface().clone();
            surface.resized(size, 1.0);
            let card = view(
                Some(&surface.root),
                2,
                ViewKind::View,
                rect(10.0, 20.0, 100.0, 50.0),
            );
            {
                let mut s = card.state_mut();
                s.style.background_color = Color(0xffff_ff40);
                s.style.border_radius = Points(12.0);
                s.style.windows_backdrop = Some(nsh_core::WindowsBackdrop::default());
            }
            let back = target(&gfx, size);
            let drawn = draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
            // SAFETY: the test's own window.
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
            drawn.backdrops
        };
        assert!(backdrops(false).is_empty());
        let shown = backdrops(true);
        if !crate::backdrop::supported() {
            // Before Windows 11 there is no blur to place.
            assert!(shown.is_empty());
            return;
        }
        assert_eq!(shown.len(), 1);
        let at = &shown[0];
        assert_eq!(at.size, (100, 50));
        assert_eq!((at.matrix.M31, at.matrix.M32), (10.0, 20.0));
        assert_eq!(at.radii, [12.0; 4]);
        assert_eq!(at.alpha, 1.0);
    }

    /// A see-through window's frames collect their backdrops' placements in
    /// one buffer, which the surface keeps between frames.
    #[test]
    fn backdrop_placements_reuse_the_buffer_of_the_frame_before() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        if !crate::backdrop::supported() {
            return;
        }
        let size = (240, 140);
        let app = crate::app::AppView::new(
            None,
            crate::app::AppOptions {
                size: (240, 140),
                transparent: true,
                skip_taskbar: true,
                ..Default::default()
            },
        )
        .unwrap();
        let surface = app.surface().clone();
        surface.resized(size, 1.0);
        let card = view(
            Some(&surface.root),
            2,
            ViewKind::View,
            rect(10.0, 20.0, 100.0, 50.0),
        );
        card.state_mut().style.windows_backdrop = Some(nsh_core::WindowsBackdrop::default());
        let back = target(&gfx, size);
        let first = draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        assert_eq!(first.backdrops.len(), 1);
        let buffer = first.backdrops.as_ptr();
        let capacity = first.backdrops.capacity();
        surface.keep_backdrops(first.backdrops);
        // Takes the address of a buffer that was freed instead of kept.
        let _decoy = Vec::<crate::compose::Placement>::with_capacity(capacity);
        let second = draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        // SAFETY: the test's own window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
        assert_eq!(second.backdrops.len(), 1);
        assert_eq!(second.backdrops.as_ptr(), buffer);
    }

    /// A uniform background fill draws a rounded rectangle and makes no
    /// geometry; corners that differ make one.
    #[test]
    fn a_uniform_background_fill_makes_no_geometry() {
        let Ok(gfx) = gfx::get() else {
            // No Direct3D device, not even WARP.
            return;
        };
        let size = (80, 60);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        let root = surface.root.clone();
        let uniform = view(Some(&root), 2, ViewKind::View, rect(10.0, 10.0, 40.0, 30.0));
        {
            let mut s = uniform.state_mut();
            s.style.background_color = Color(0x224488ff);
            s.style.border_radius = Points(8.0);
        }
        let into = target(&gfx, size);
        crate::decor::probe::reset();
        draw_into(&surface, &gfx, &into, 1.0, false, None, None, None).unwrap();
        assert_eq!(crate::decor::probe::geometries(), 0);

        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        let root = surface.root.clone();
        let differing = view(Some(&root), 2, ViewKind::View, rect(10.0, 10.0, 40.0, 30.0));
        {
            let mut s = differing.state_mut();
            s.style.background_color = Color(0x224488ff);
            s.style.border_radius = Points(8.0);
            s.style.corner_radius.top_right = Some(Points(2.0));
        }
        let into = target(&gfx, size);
        crate::decor::probe::reset();
        draw_into(&surface, &gfx, &into, 1.0, false, None, None, None).unwrap();
        assert_eq!(crate::decor::probe::geometries(), 1);
    }

    /// A `maskImage` fades the view along its gradient and cuts a child
    /// that overflows the view's box.
    #[test]
    fn a_mask_image_fades_the_view_and_cuts_its_overflow() {
        use nsh_core::{ColorStop, Gradient, GradientKind, geometry::deg};
        let Ok(gfx) = gfx::get() else {
            // No Direct3D device, not even WARP.
            return;
        };
        let size = (120, 40);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        let root = surface.root.clone();
        let masked = view(Some(&root), 2, ViewKind::View, rect(0.0, 0.0, 100.0, 40.0));
        {
            let mut s = masked.state_mut();
            s.style.background_color = Color(0xff0000ff);
            let stop = |color| ColorStop {
                color,
                position: None,
            };
            let g = Gradient {
                kind: GradientKind::Linear { angle: deg(90.0) },
                stops: vec![stop(Color(0x000000ff)), stop(Color(0x00000000))],
                repeating: false,
            };
            s.style.effects = Some(std::sync::Arc::new(Effects {
                mask_images: vec![g],
                ..Effects::default()
            }));
        }
        let child = view(
            Some(&masked),
            4,
            ViewKind::View,
            rect(80.0, 0.0, 40.0, 40.0),
        );
        child.state_mut().style.background_color = Color(0x0000ffff);
        let into = target(&gfx, size);
        draw_into(&surface, &gfx, &into, 1.0, false, None, None, None).unwrap();
        let pixels = read(&gfx, &into, size);
        // BGRA over the surface's white: red shows as a low green channel.
        let px = |x: u32| {
            let i = ((20 * size.0 + x) * 4) as usize;
            [pixels[i], pixels[i + 1], pixels[i + 2]]
        };
        assert!(px(2)[1] < 16, "red at the start: {:?}", px(2));
        assert!(
            (100..160).contains(&px(50)[1]),
            "half at the middle: {:?}",
            px(50)
        );
        assert!(px(98)[1] > 240, "clear at the end: {:?}", px(98));
        assert_eq!(px(110), [255; 3], "the overflowing child is cut");
    }

    /// A scroll view's fading edges fade its content at the end with
    /// content beyond it, not at the end it has reached, and leave the
    /// built-in bar (pinned over the viewport) as it is.
    #[test]
    fn fading_edges_fade_the_content_and_not_the_pinned_bar() {
        let Ok(gfx) = gfx::get() else {
            // No Direct3D device, not even WARP.
            return;
        };
        let size = (60, 100);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        surface.root.state_mut().style.background_color = Color::rgba(255, 255, 255, 255);
        let scroller = view(
            Some(&surface.root),
            2,
            ViewKind::Scroll,
            rect(0.0, 0.0, 60.0, 100.0),
        );
        crate::scroll::config(&surface, &scroller, false, false, false, false);
        crate::scroll::content(
            &surface,
            &scroller,
            nsh_core::Size::new(Points(60.0), Points(300.0)),
        );
        let content = view(
            Some(&scroller),
            4,
            ViewKind::View,
            rect(0.0, 0.0, 40.0, 300.0),
        );
        content.state_mut().style.background_color = Color::rgba(255, 0, 0, 255);
        let bar = view(
            Some(&scroller),
            6,
            ViewKind::View,
            rect(40.0, 0.0, 20.0, 100.0),
        );
        bar.state_mut().style.background_color = Color::rgba(0, 0, 255, 255);
        let behavior = nsh_core::ScrollBehavior {
            fading_edge: nsh_core::FadingEdge::both(Points(20.0)),
            ..Default::default()
        };
        crate::scroll::behavior(&surface, &scroller, &behavior);
        let mut pinned = nsh_core::StickyCell::default();
        pinned.cell = 6;
        pinned.pinned = true;
        crate::scroll::sticky(&surface, &scroller, vec![pinned]);

        let into = target(&gfx, size);
        draw_into(&surface, &gfx, &into, 1.0, false, None, None, None).unwrap();
        let pixels = read(&gfx, &into, size);
        // BGRA over white: red keeps a low green channel, faded red a high one.
        let px = |x: u32, y: u32| {
            let i = ((y * size.0 + x) * 4) as usize;
            [pixels[i], pixels[i + 1], pixels[i + 2]]
        };
        assert!(
            px(20, 1)[1] < 16,
            "nothing above: the top is not faded: {:?}",
            px(20, 1)
        );
        assert!(
            px(20, 50)[1] < 16,
            "the middle is not faded: {:?}",
            px(20, 50)
        );
        assert!(
            px(20, 99)[1] > 200,
            "content below: the bottom fades: {:?}",
            px(20, 99)
        );
        assert!(
            (64..192).contains(&px(20, 90)[1]),
            "half way into the fade: {:?}",
            px(20, 90)
        );
        assert_eq!(px(50, 99), [255, 0, 0], "the pinned bar is not faded");
    }

    /// A mirrored (RTL) horizontal scroll view starts at its right edge and
    /// overflows past its left edge, so its fading edges mirror accordingly at
    /// start, middle, and end scroll offsets while leaving a pinned bar whole.
    #[test]
    fn mirrored_horizontal_fading_edges_fade_the_overflowing_side() {
        let Ok(gfx) = gfx::get() else {
            // No Direct3D device, not even WARP.
            return;
        };
        let size = (100, 40);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        surface.root.state_mut().style.background_color = Color::rgba(255, 255, 255, 255);
        let scroller = view(
            Some(&surface.root),
            2,
            ViewKind::Scroll,
            rect(0.0, 0.0, 100.0, 40.0),
        );
        crate::scroll::config(&surface, &scroller, true, false, false, true);
        crate::scroll::content(
            &surface,
            &scroller,
            nsh_core::Size::new(Points(300.0), Points(40.0)),
        );
        let content = view(
            Some(&scroller),
            4,
            ViewKind::View,
            rect(0.0, 0.0, 300.0, 40.0),
        );
        content.state_mut().style.background_color = Color::rgba(255, 0, 0, 255);
        let bar = view(
            Some(&scroller),
            6,
            ViewKind::View,
            rect(0.0, 32.0, 100.0, 8.0),
        );
        bar.state_mut().style.background_color = Color::rgba(0, 0, 255, 255);
        let behavior = nsh_core::ScrollBehavior {
            fading_edge: nsh_core::FadingEdge {
                start: Points(20.0),
                end: Points(40.0),
            },
            ..Default::default()
        };
        crate::scroll::behavior(&surface, &scroller, &behavior);
        let mut pinned = nsh_core::StickyCell::default();
        pinned.cell = 6;
        pinned.pinned = true;
        crate::scroll::sticky(&surface, &scroller, vec![pinned]);

        let into = target(&gfx, size);
        let render_at = |x: f32| {
            scroller.state_mut().scroll.as_mut().unwrap().x = Points(x);
            bar.state_mut().shift = (x, 0.0);
            draw_into(&surface, &gfx, &into, 1.0, false, None, None, None).unwrap();
            read(&gfx, &into, size)
        };
        let px = |pixels: &[u8], x: u32, y: u32| {
            let i = ((y * size.0 + x) * 4) as usize;
            [pixels[i], pixels[i + 1], pixels[i + 2]]
        };

        // Start (x = 0): content overflows past the physical left edge only.
        let pixels = render_at(0.0);
        assert!(
            px(&pixels, 1, 16)[1] > 200,
            "start: left edge fades: {:?}",
            px(&pixels, 1, 16)
        );
        assert!(
            (64..192).contains(&px(&pixels, 10, 16)[1]),
            "start: halfway into 20 pt left fade: {:?}",
            px(&pixels, 10, 16)
        );
        assert!(
            px(&pixels, 50, 16)[1] < 16,
            "start: middle is not faded: {:?}",
            px(&pixels, 50, 16)
        );
        assert!(
            px(&pixels, 98, 16)[1] < 16,
            "start: right edge is not faded: {:?}",
            px(&pixels, 98, 16)
        );
        assert_eq!(
            px(&pixels, 1, 36),
            [255, 0, 0],
            "start: pinned bar at left edge is not faded"
        );

        // Middle (x = 100): content overflows past both physical edges.
        let pixels = render_at(100.0);
        assert!(
            px(&pixels, 1, 16)[1] > 200,
            "middle: left edge fades: {:?}",
            px(&pixels, 1, 16)
        );
        assert!(
            px(&pixels, 50, 16)[1] < 16,
            "middle: center is not faded: {:?}",
            px(&pixels, 50, 16)
        );
        assert!(
            (64..192).contains(&px(&pixels, 80, 16)[1]),
            "middle: halfway into 40 pt right fade: {:?}",
            px(&pixels, 80, 16)
        );
        assert!(
            px(&pixels, 98, 16)[1] > 200,
            "middle: right edge fades: {:?}",
            px(&pixels, 98, 16)
        );

        // End (x = 200): content overflows past the physical right edge only.
        let pixels = render_at(200.0);
        assert!(
            px(&pixels, 1, 16)[1] < 16,
            "end: left edge is not faded: {:?}",
            px(&pixels, 1, 16)
        );
        assert!(
            px(&pixels, 50, 16)[1] < 16,
            "end: middle is not faded: {:?}",
            px(&pixels, 50, 16)
        );
        assert!(
            (64..192).contains(&px(&pixels, 80, 16)[1]),
            "end: halfway into 40 pt right fade: {:?}",
            px(&pixels, 80, 16)
        );
        assert!(
            px(&pixels, 98, 16)[1] > 200,
            "end: right edge fades: {:?}",
            px(&pixels, 98, 16)
        );
        assert_eq!(
            px(&pixels, 98, 36),
            [255, 0, 0],
            "end: pinned bar at right edge is not faded"
        );
    }

    /// Damage that meets a parent's own decoration repaints it and the
    /// child in it, while a child outside the damage stays as it was: the
    /// partial frame is the whole frame byte for byte.
    #[test]
    fn a_partial_frame_repaints_a_parent_that_meets_the_damage() {
        let Ok(gfx) = gfx::get() else {
            // No Direct3D device, not even WARP.
            return;
        };
        let size = (240, 140);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        let root = surface.root.clone();
        let parent = view(
            Some(&root),
            2,
            ViewKind::View,
            rect(20.0, 20.0, 160.0, 90.0),
        );
        {
            let mut s = parent.state_mut();
            s.style.background_color = Color(0x224488ff);
            s.style.border_radius = Points(12.0);
            s.style.borders.widths = Edges::all(Points(2.0));
            s.style.borders.colors = [Color(0x112233ff); 4];
            s.style.effects = Some(std::sync::Arc::new(Effects {
                box_shadows: vec![BoxShadow {
                    blur: Points(8.0),
                    color: Color(0x0000_0080),
                    ..BoxShadow::default()
                }],
                ..Effects::default()
            }));
        }
        let near = view(
            Some(&parent),
            4,
            ViewKind::View,
            rect(30.0, 30.0, 40.0, 30.0),
        );
        near.state_mut().style.background_color = Color(0xee2222ff);
        let far = view(
            Some(&parent),
            6,
            ViewKind::View,
            rect(110.0, 40.0, 30.0, 30.0),
        );
        far.state_mut().style.background_color = Color(0x2222eeff);

        let back = target(&gfx, size);
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        // The near child changes; the damage around it also meets the
        // parent's own background and border, and stops short of the far
        // child.
        near.state_mut().style.background_color = Color(0xee8822ff);
        // Around the near child (world 50..90 × 50..80), short of the far
        // child (110..140).
        let areas = [rect_f(48.0, 48.0, 44.0, 34.0)];
        fill_with_damage_and_compare_whole(&surface, &gfx, &back, size, &areas);
    }

    /// A parent whose own painted area misses every damage rectangle paints
    /// none of its own decoration, while its damaged child still draws and
    /// the pixels equal a whole frame's.
    ///
    /// The decoration probe's failing-first run, on the traversal before the
    /// own-paint skip, counted for the parent (id 2): `draw_backdrop` 1,
    /// `draw_background` 1 and its outer-shadow bake 1, while the child's
    /// damage was the only thing changed. With the skip: 0 / 0 / 0, and the
    /// child still reaches `draw_background` (1).
    #[test]
    fn a_partial_frame_draws_a_child_without_repainting_its_parent() {
        let Ok(gfx) = gfx::get() else {
            // No Direct3D device, not even WARP.
            return;
        };
        let size = (260, 140);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        let root = surface.root.clone();
        let parent = view(
            Some(&root),
            2,
            ViewKind::View,
            rect(20.0, 20.0, 100.0, 60.0),
        );
        {
            let mut s = parent.state_mut();
            s.style.background_color = Color(0x224488ff);
            s.style.border_radius = Points(10.0);
            s.style.borders.widths = Edges::all(Points(2.0));
            s.style.borders.colors = [Color(0x112233ff); 4];
            s.style.effects = Some(std::sync::Arc::new(Effects {
                box_shadows: vec![BoxShadow {
                    blur: Points(8.0),
                    color: Color(0x0000_0080),
                    ..BoxShadow::default()
                }],
                ..Effects::default()
            }));
        }
        // Outside the parent's bounds (and its shadow): damage there meets
        // neither the parent's own area nor its outset.
        let child = view(
            Some(&parent),
            4,
            ViewKind::View,
            rect(150.0, 20.0, 40.0, 30.0),
        );
        child.state_mut().style.background_color = Color(0xee2222ff);

        let back = target(&gfx, size);
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        child.state_mut().style.background_color = Color(0x22ee22ff);
        // The child's whole area (world 170..210 × 40..70), which misses
        // the parent's own area and its shadow's outset.
        let areas = [rect_f(168.0, 38.0, 44.0, 34.0)];
        crate::decor::probe::reset();
        draw_into(&surface, &gfx, &back, 1.0, false, None, Some(&areas), None).unwrap();
        let parent_counts = crate::decor::probe::counts(parent.id());
        assert_eq!(
            parent_counts,
            crate::decor::probe::Counts::default(),
            "an off-damage parent paints no own decoration"
        );
        assert!(
            crate::decor::probe::counts(child.id()).backgrounds >= 1,
            "the damaged child still draws"
        );
        let fresh = target(&gfx, size);
        draw_into(&surface, &gfx, &fresh, 1.0, false, None, None, None).unwrap();
        assert_same_pixels(&gfx, &back, &fresh, size, "the off-damage parent");
    }

    /// The same parent with damage over its shadow: its decoration does
    /// run (the probe's in-damage baseline), and the cleared shadow area is
    /// painted as a whole frame paints it.
    #[test]
    fn a_partial_frame_repaints_a_parent_whose_shadow_meets_the_damage() {
        let Ok(gfx) = gfx::get() else {
            // No Direct3D device, not even WARP.
            return;
        };
        let size = (260, 140);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        let root = surface.root.clone();
        let parent = view(
            Some(&root),
            2,
            ViewKind::View,
            rect(20.0, 20.0, 100.0, 60.0),
        );
        {
            let mut s = parent.state_mut();
            s.style.background_color = Color(0x224488ff);
            s.style.effects = Some(std::sync::Arc::new(Effects {
                box_shadows: vec![BoxShadow {
                    blur: Points(8.0),
                    color: Color(0x0000_0080),
                    ..BoxShadow::default()
                }],
                ..Effects::default()
            }));
        }
        let child = view(
            Some(&parent),
            4,
            ViewKind::View,
            rect(30.0, 30.0, 30.0, 20.0),
        );
        child.state_mut().style.background_color = Color(0xee2222ff);

        let back = target(&gfx, size);
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        // The shadow below the box: its bounds reach in, the box does not.
        let areas = [rect_f(20.0, 82.0, 100.0, 12.0)];
        crate::decor::probe::reset();
        draw_into(&surface, &gfx, &back, 1.0, false, None, Some(&areas), None).unwrap();
        let counts = crate::decor::probe::counts(parent.id());
        assert!(counts.backdrops >= 1, "{counts:?}");
        assert!(counts.backgrounds >= 1, "{counts:?}");
        assert!(counts.shadows >= 1, "{counts:?}");
        let fresh = target(&gfx, size);
        draw_into(&surface, &gfx, &fresh, 1.0, false, None, None, None).unwrap();
        assert_same_pixels(&gfx, &back, &fresh, size, "the damaged shadow");
    }

    /// A parent with no damage of its own still reaches its overflowing
    /// child, which draws over a sibling that changed beneath it.
    #[test]
    fn a_partial_frame_keeps_an_overflowing_child_over_a_changed_sibling() {
        let Ok(gfx) = gfx::get() else {
            // No Direct3D device, not even WARP.
            return;
        };
        let size = (260, 140);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        let root = surface.root.clone();
        // Drawn first: the overflowing child covers part of it.
        let sibling = view(
            Some(&root),
            2,
            ViewKind::View,
            rect(150.0, 50.0, 40.0, 40.0),
        );
        sibling.state_mut().style.background_color = Color(0x2222eeff);
        let parent = view(
            Some(&root),
            4,
            ViewKind::View,
            rect(20.0, 20.0, 100.0, 60.0),
        );
        parent.state_mut().style.background_color = Color(0x224488ff);
        let child = view(
            Some(&parent),
            6,
            ViewKind::View,
            rect(100.0, 40.0, 80.0, 20.0),
        );
        child.state_mut().style.background_color = Color(0xeeee22ff);

        let back = target(&gfx, size);
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        sibling.state_mut().style.background_color = Color(0x22ee22ff);
        // Over the sibling only: the parent's own area (and shadow) is
        // elsewhere, the overflowing child is here.
        let areas = [rect_f(149.0, 49.0, 42.0, 42.0)];
        fill_with_damage_and_compare_whole(&surface, &gfx, &back, size, &areas);
    }

    /// Rounded clips, opacity below 1, transforms, a projective view and a
    /// blended view keep exactly a whole frame's pixels when only damage
    /// draws.
    #[test]
    fn a_partial_frame_keeps_clips_opacity_and_transforms() {
        let Ok(gfx) = gfx::get() else {
            // No Direct3D device, not even WARP.
            return;
        };
        let size = (240, 140);

        // A rounded clip: the child's edge is cut by the parent's corners.
        {
            let surface = Surface::new(Default::default());
            surface.resized(size, 1.0);
            let root = surface.root.clone();
            let parent = view(
                Some(&root),
                2,
                ViewKind::View,
                rect(30.0, 20.0, 100.0, 60.0),
            );
            {
                let mut s = parent.state_mut();
                s.style.background_color = Color(0x224488ff);
                s.style.border_radius = Points(16.0);
                s.style.overflow_hidden = true;
            }
            let child = view(
                Some(&parent),
                4,
                ViewKind::View,
                rect(10.0, 10.0, 140.0, 80.0),
            );
            child.state_mut().style.background_color = Color(0xee2222ff);
            let back = target(&gfx, size);
            draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
            assert!(surface.take_damage().is_none(), "the first frame is whole");
            child.state_mut().style.background_color = Color(0x22ee22ff);
            let areas = changed_areas(&surface, size);
            fill_with_damage_and_compare_whole(&surface, &gfx, &back, size, &areas);
        }

        // Opacity below 1: the parent's group must still fade the child of
        // an off-damage parent as one.
        {
            let surface = Surface::new(Default::default());
            surface.resized(size, 1.0);
            let root = surface.root.clone();
            let parent = view(Some(&root), 2, ViewKind::View, rect(20.0, 20.0, 80.0, 40.0));
            {
                let mut s = parent.state_mut();
                s.style.background_color = Color(0x224488ff);
                s.style.opacity = 0.5;
            }
            let child = view(
                Some(&parent),
                4,
                ViewKind::View,
                rect(120.0, 20.0, 30.0, 30.0),
            );
            child.state_mut().style.background_color = Color(0xee2222ff);
            let back = target(&gfx, size);
            draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
            assert!(surface.take_damage().is_none(), "the first frame is whole");
            child.state_mut().style.background_color = Color(0x22ee22ff);
            let areas = changed_areas(&surface, size);
            fill_with_damage_and_compare_whole(&surface, &gfx, &back, size, &areas);
        }

        // A translation and a scale move the child's damage with it.
        {
            let surface = Surface::new(Default::default());
            surface.resized(size, 1.0);
            let root = surface.root.clone();
            let parent = view(Some(&root), 2, ViewKind::View, rect(20.0, 20.0, 60.0, 40.0));
            {
                let mut s = parent.state_mut();
                s.style.background_color = Color(0x224488ff);
                s.style.transform.push(TransformKind::TranslateX, 100.0);
                s.style.transform.push(TransformKind::Scale, 1.5);
            }
            let child = view(
                Some(&parent),
                4,
                ViewKind::View,
                rect(200.0, 20.0, 20.0, 20.0),
            );
            child.state_mut().style.background_color = Color(0xee2222ff);
            let back = target(&gfx, size);
            draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
            assert!(surface.take_damage().is_none(), "the first frame is whole");
            child.state_mut().style.background_color = Color(0x22ee22ff);
            let areas = changed_areas(&surface, size);
            fill_with_damage_and_compare_whole(&surface, &gfx, &back, size, &areas);
        }

        // A projective view draws offscreen and is mapped whole; a sibling
        // change around it still leaves the partial frame exact.
        {
            let surface = Surface::new(Default::default());
            surface.resized(size, 1.0);
            let root = surface.root.clone();
            let projected = view(Some(&root), 2, ViewKind::View, rect(20.0, 20.0, 80.0, 50.0));
            {
                let mut s = projected.state_mut();
                s.style.background_color = Color(0x224488ff);
                s.style.transform.push(TransformKind::Perspective, 600.0);
                s.style.transform.push(TransformKind::RotateY, 30.0);
            }
            view(
                Some(&projected),
                4,
                ViewKind::View,
                rect(10.0, 10.0, 60.0, 30.0),
            )
            .state_mut()
            .style
            .background_color = Color(0xee2222ff);
            let sibling = view(
                Some(&root),
                6,
                ViewKind::View,
                rect(150.0, 20.0, 50.0, 50.0),
            );
            sibling.state_mut().style.background_color = Color(0x2222eeff);
            let back = target(&gfx, size);
            draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
            assert!(surface.take_damage().is_none(), "the first frame is whole");
            sibling.state_mut().style.background_color = Color(0x22ee22ff);
            let areas = changed_areas(&surface, size);
            fill_with_damage_and_compare_whole(&surface, &gfx, &back, size, &areas);
        }

        // A blended view draws offscreen and composites with the backdrop.
        {
            let surface = Surface::new(Default::default());
            surface.resized(size, 1.0);
            let root = surface.root.clone();
            let blended = view(Some(&root), 2, ViewKind::View, rect(20.0, 20.0, 80.0, 50.0));
            {
                let mut s = blended.state_mut();
                s.style.background_color = Color(0x224488ff);
                s.style.blend_mode = BlendMode::Multiply;
            }
            let child = view(
                Some(&blended),
                4,
                ViewKind::View,
                rect(10.0, 10.0, 60.0, 30.0),
            );
            child.state_mut().style.background_color = Color(0xee2222ff);
            let back = target(&gfx, size);
            draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
            assert!(surface.take_damage().is_none(), "the first frame is whole");
            child.state_mut().style.background_color = Color(0x22ee22ff);
            let areas = changed_areas(&surface, size);
            fill_with_damage_and_compare_whole(&surface, &gfx, &back, size, &areas);
        }
    }

    /// Hosted items draw above the children in a partial frame too, and the
    /// child under one repaints where damage goes.
    #[test]
    fn a_partial_frame_keeps_hosted_items_above_the_children() {
        let Ok(gfx) = gfx::get() else {
            // No Direct3D device, not even WARP.
            return;
        };
        let size = (240, 140);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        let root = surface.root.clone();
        let parent = view(
            Some(&root),
            2,
            ViewKind::View,
            rect(20.0, 20.0, 100.0, 60.0),
        );
        parent.state_mut().style.background_color = Color(0x224488ff);
        let child = view(
            Some(&parent),
            4,
            ViewKind::View,
            rect(20.0, 10.0, 50.0, 30.0),
        );
        child.state_mut().style.background_color = Color(0xee2222ff);
        // Inside the child: the item covers part of what changed.
        let item: Rc<dyn Hosted> = Rc::new(RedItem);
        parent.set_native(&item, rect(40.0, 15.0, 20.0, 15.0));

        let back = target(&gfx, size);
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        child.state_mut().style.background_color = Color(0x22ee22ff);
        // The child's whole box (world 40..90 × 30..60), nothing more.
        let areas = [rect_f(39.0, 29.0, 52.0, 32.0)];
        fill_with_damage_and_compare_whole(&surface, &gfx, &back, size, &areas);
    }

    /// A parent that reads a backdrop is given the current pixels under it
    /// in a partial frame, exactly as in a whole one, even when its own
    /// painted area misses the damage: once for the parent, and once for a
    /// deeper reader below it.
    #[test]
    fn a_partial_frame_applies_backdrop_readers_with_off_damage_parent() {
        let Ok(gfx) = gfx::get() else {
            // No Direct3D device, not even WARP.
            return;
        };
        let size = (280, 150);
        let surface = Surface::new(Default::default());
        // Without a GPU the shader reads nothing; the fixture cannot run.
        if !surface.wait_for_shader_renderer() {
            return;
        }
        surface.resized(size, 1.0);
        let root = surface.root.clone();
        let behind = view(Some(&root), 2, ViewKind::View, rect(0.0, 0.0, 280.0, 150.0));
        behind.state_mut().style.background_color = Color(0x334455ff);
        let mut warnings = Vec::new();
        let mut reader_layer = || {
            let shader = nsh_core::shader::Shader::compile(
                "fn shade(uv: vec2f) -> vec4f { return sample_backdrop(uv); }",
            )
            .expect("a shader");
            let mut layer = nsh_core::shader::ShaderLayer::new(shader, &[], &mut warnings);
            layer.role = nsh_core::shader::ShaderRole::Fill;
            std::sync::Arc::new(layer)
        };
        let parent = view(
            Some(&root),
            4,
            ViewKind::View,
            rect(20.0, 20.0, 100.0, 60.0),
        );
        crate::shader::set(&surface, &parent, Some(reader_layer()));
        // Off the parent's box and overflow: damage here misses its own
        // painted area.
        let child = view(
            Some(&parent),
            6,
            ViewKind::View,
            rect(150.0, 20.0, 40.0, 30.0),
        );
        child.state_mut().style.background_color = Color(0x22ee22ff);

        let back = target(&gfx, size);
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        assert!(surface.take_damage().is_none(), "the first frame is whole");
        child.state_mut().style.background_color = Color(0xee2222ff);
        let areas = [rect_f(168.0, 38.0, 44.0, 34.0)];
        let (partial, whole, fresh) = backdrop_pixels(&surface, &gfx, &back, size, &areas);
        assert_eq!(partial.len(), 1, "the parent reads its backdrop once");
        assert_eq!(partial, whole);
        assert_same_pixels(&gfx, &back, &fresh, size, "backdrop reader");

        // A deeper reader below an off-damage parent: both must be read.
        let surface = Surface::new(Default::default());
        if !surface.wait_for_shader_renderer() {
            return;
        }
        surface.resized(size, 1.0);
        let root = surface.root.clone();
        let behind = view(Some(&root), 2, ViewKind::View, rect(0.0, 0.0, 280.0, 150.0));
        behind.state_mut().style.background_color = Color(0x334455ff);
        let mut warnings = Vec::new();
        let mut reader_layer = || {
            let shader = nsh_core::shader::Shader::compile(
                "fn shade(uv: vec2f) -> vec4f { return sample_backdrop(uv); }",
            )
            .expect("a shader");
            let mut layer = nsh_core::shader::ShaderLayer::new(shader, &[], &mut warnings);
            layer.role = nsh_core::shader::ShaderRole::Fill;
            std::sync::Arc::new(layer)
        };
        let outer = view(
            Some(&root),
            4,
            ViewKind::View,
            rect(20.0, 20.0, 100.0, 60.0),
        );
        crate::shader::set(&surface, &outer, Some(reader_layer()));
        let inner = view(
            Some(&outer),
            6,
            ViewKind::View,
            rect(150.0, 0.0, 80.0, 40.0),
        );
        crate::shader::set(&surface, &inner, Some(reader_layer()));
        let leaf = view(
            Some(&inner),
            8,
            ViewKind::View,
            rect(100.0, 20.0, 30.0, 20.0),
        );
        leaf.state_mut().style.background_color = Color(0x22ee22ff);

        let back = target(&gfx, size);
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        assert!(surface.take_damage().is_none(), "the first frame is whole");
        leaf.state_mut().style.background_color = Color(0xee2222ff);
        // Over the leaf outside both readers' boxes.
        let areas = [rect_f(268.0, 38.0, 34.0, 24.0)];
        let (partial, whole, fresh) = backdrop_pixels(&surface, &gfx, &back, size, &areas);
        assert_eq!(partial.len(), 2, "the parent and the deeper reader read");
        assert_eq!(partial, whole);
        assert_same_pixels(&gfx, &back, &fresh, size, "nested backdrop readers");
    }

    /// A partial frame that mutates the background behind a scaled or rotated
    /// shader backdrop reader expands damage over the reader's transformed
    /// bounds and captures the exact same backdrop pixels as a fresh whole frame.
    #[test]
    fn a_partial_frame_updates_scaled_and_rotated_shader_backdrop_readers() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        let size = (240, 240);
        for (label, kind, value) in [
            ("scale(2)", nsh_core::TransformKind::Scale, 2.0),
            ("rotate(45deg)", nsh_core::TransformKind::Rotate, 45.0),
        ] {
            let surface = Surface::new(Default::default());
            if !surface.wait_for_shader_renderer() {
                return;
            }
            surface.resized(size, 1.0);
            let root = surface.root.clone();
            let left_bg = view(Some(&root), 2, ViewKind::View, rect(0.0, 0.0, 120.0, 240.0));
            left_bg.state_mut().style.background_color = Color(0x224488ff);
            let right_bg = view(
                Some(&root),
                3,
                ViewKind::View,
                rect(120.0, 0.0, 120.0, 240.0),
            );
            right_bg.state_mut().style.background_color = Color(0x22cc44ff);
            // A patch on the right side behind both `scale(2)` ([60..180]) and
            // `rotate(45deg)` ([77.6..162.4]), past the old untransformed 60pt
            // read strip ([60..120]).
            let patch = view(
                Some(&root),
                5,
                ViewKind::View,
                rect(135.0, 100.0, 25.0, 40.0),
            );
            patch.state_mut().style.background_color = Color(0x22cc44ff);

            let shader = nsh_core::shader::Shader::compile(
                "fn shade(uv: vec2f) -> vec4f { return sample_backdrop(uv); }",
            )
            .expect("a shader");
            let mut layer = nsh_core::shader::ShaderLayer::new(shader, &[], &mut Vec::new());
            layer.role = nsh_core::shader::ShaderRole::Fill;
            let reader = view(Some(&root), 4, ViewKind::View, rect(90.0, 90.0, 60.0, 60.0));
            {
                let mut transform = nsh_core::Transform::IDENTITY;
                transform.push(kind, value);
                reader.state_mut().style.transform = transform;
            }
            crate::shader::set(&surface, &reader, Some(std::sync::Arc::new(layer)));

            let back = target(&gfx, size);
            draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
            assert!(
                surface.take_damage().is_none(),
                "{label}: first frame is whole"
            );

            // Mutate only `patch` behind the transformed reader and run the
            // same `backdrop_areas_in` -> `with_backdrops` expansion as `frame`.
            patch.state_mut().style.background_color = Color(0xee3322ff);
            let raw_damage = [rect_f(134.0, 99.0, 27.0, 42.0)];
            let reader_areas = crate::shader::backdrop_areas_in(&surface, &root);
            let expanded = with_backdrops(
                pixel_rects(&raw_damage, 1.0, size),
                &pixel_rects(&reader_areas, 1.0, size),
            );
            let areas = dip_rects(&expanded, 1.0);
            let (partial, whole, fresh) = backdrop_pixels(&surface, &gfx, &back, size, &areas);
            assert_eq!(partial.len(), 1, "{label}: reader captures once");
            assert_eq!(partial, whole, "{label}: partial backdrop must match whole");
            assert_same_pixels(&gfx, &back, &fresh, size, label);
        }
    }

    /// The backdrop pixels the shaders read in a partial frame over `back`,
    /// in a fresh whole frame, and that frame's bitmap.
    fn backdrop_pixels(
        surface: &Rc<Surface>,
        gfx: &Gfx,
        back: &ID2D1Bitmap1,
        size: (u32, u32),
        areas: &[D2D_RECT_F],
    ) -> (Vec<Vec<u8>>, Vec<Vec<u8>>, ID2D1Bitmap1) {
        crate::shader::set_capture();
        draw_into(surface, gfx, back, 1.0, false, None, Some(areas), None).unwrap();
        let partial = crate::shader::take_capture();
        crate::shader::set_capture();
        let fresh = target(gfx, size);
        draw_into(surface, gfx, &fresh, 1.0, false, None, None, None).unwrap();
        let whole = crate::shader::take_capture();
        (partial, whole, fresh)
    }

    /// A canvas's animated change draws again only where it paints, and the
    /// partial frame paints what a whole one does.
    #[test]
    fn an_animated_canvas_draws_only_its_changed_area() {
        use std::sync::Arc;

        use nsh_core::{
            animation::AnimationValue,
            canvas::{CanvasOp, Damage, Drawing, Num, Paint},
        };

        let Ok(gfx) = gfx::get() else {
            // No Direct3D device, not even WARP.
            return;
        };
        let size = (240, 140);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        let root = surface.root.clone();
        let canvas = view(
            Some(&root),
            2,
            ViewKind::Canvas,
            rect(20.0, 20.0, 100.0, 60.0),
        );
        crate::canvas::create(&canvas);
        // A square that moves with slot 0, on a canvas much larger than it.
        crate::canvas::set(
            &surface,
            &canvas,
            Arc::new(Drawing {
                ops: vec![
                    CanvasOp::FillStyle(Paint::Color(Color(0xcc2244ff))),
                    CanvasOp::FillRect([
                        Num::Slot(0),
                        Num::Const(10.0),
                        Num::Const(10.0),
                        Num::Const(10.0),
                    ]),
                ],
                slots: Vec::new(),
                nodes: Vec::new(),
                view_paints: Vec::new(),
            }),
        );

        let back = target(&gfx, size);
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        assert!(surface.take_damage().is_none(), "the first frame is whole");

        // The slot moves the square 40 points: only where it was and where
        // it is now changes.
        match crate::canvas::set_args(&canvas, &[(0, AnimationValue::Number(40.0))]) {
            Damage::Rect(rect) => canvas.changed_rect(rect),
            Damage::All => canvas.changed(),
            Damage::None => panic!("the changed slot paints"),
        }
        let damage = surface.take_damage().expect("the changed area");
        let areas: Vec<D2D_RECT_F> = merged(pixel_rects(&damage, 1.0, size))
            .iter()
            .map(|r| {
                rect_f(
                    r.left as f32,
                    r.top as f32,
                    (r.right - r.left) as f32,
                    (r.bottom - r.top) as f32,
                )
            })
            .collect();
        let covered: f32 = areas
            .iter()
            .map(|r| (r.right - r.left) * (r.bottom - r.top))
            .sum();
        assert!(covered < 100.0 * 60.0, "smaller than the canvas: {areas:?}");
        draw_into(&surface, &gfx, &back, 1.0, false, None, Some(&areas), None).unwrap();

        let fresh = target(&gfx, size);
        draw_into(&surface, &gfx, &fresh, 1.0, false, None, None, None).unwrap();
        assert!(read(&gfx, &back, size) == read(&gfx, &fresh, size));
    }

    /// Where a subtree left out of a frame was painted is forgotten with
    /// it: the views it holds would otherwise add where they were last
    /// drawn to every later change of a view around them.
    #[test]
    fn a_subtree_left_out_forgets_where_it_was_painted() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        let size = (240, 240);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        let panel = view(
            Some(&surface.root),
            2,
            ViewKind::View,
            rect(0.0, 0.0, 200.0, 200.0),
        );
        panel.state_mut().style.overflow_hidden = true;
        let row = view(
            Some(&panel),
            4,
            ViewKind::View,
            rect(0.0, 100.0, 200.0, 40.0),
        );
        let cell = view(Some(&row), 6, ViewKind::View, rect(10.0, 10.0, 50.0, 20.0));
        cell.state_mut().style.background_color = Color(0x3366_ccff);
        let back = target(&gfx, size);
        let partial = || {
            let damage = surface.take_damage();
            draw_into(
                &surface,
                &gfx,
                &back,
                1.0,
                false,
                None,
                damage.as_deref(),
                None,
            )
            .unwrap();
        };
        partial();
        assert!(cell.painted_subtree().is_some());

        // The panel shrinks: the row is out of its sight.
        panel.state_mut().frame = rect(0.0, 0.0, 200.0, 50.0);
        panel.moved();
        partial();
        let bottom = panel.painted_subtree().map(|a| a.bottom);
        assert!(bottom.is_some_and(|b| b <= 52.0), "{bottom:?}");

        // Shown again, then hidden: the same.
        panel.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        panel.moved();
        partial();
        assert!(cell.painted_subtree().is_some());
        row.state_mut().style.hidden = true;
        row.changed();
        partial();
        assert!(cell.painted_subtree().is_none());
    }

    /// A `display: none` subtree (no size anywhere in it) is left out
    /// without visiting its views; a box of no size still draws its
    /// children that have one.
    #[test]
    fn a_subtree_of_no_size_is_left_out() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        let size = (200, 200);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        let none = Bounds::default();
        let hidden = view(Some(&surface.root), 2, ViewKind::View, none);
        let mut id = 4;
        for _ in 0..5 {
            let row = view(Some(&hidden), id, ViewKind::View, none);
            row.state_mut().style.background_color = Color(0x3366_ccff);
            view(Some(&row), id + 2, ViewKind::Text, none);
            id += 4;
        }
        // The root alone.
        assert_eq!(views_drawn(&surface, &gfx, size), 1);
        assert!(hidden.painted_subtree().is_none());

        // An absolutely placed child of a box of no size.
        let child = view(
            Some(&hidden),
            100,
            ViewKind::View,
            rect(10.0, 10.0, 40.0, 40.0),
        );
        child.state_mut().style.background_color = Color(0x3366_ccff);
        assert_eq!(views_drawn(&surface, &gfx, size), 3);
        // Unless the box clips it away.
        hidden.state_mut().style.overflow_hidden = true;
        assert_eq!(views_drawn(&surface, &gfx, size), 1);
    }

    /// A change wholly outside the window leaves nothing to draw, which
    /// `frame` tells apart from `None`, the whole window.
    #[test]
    fn changes_outside_the_window_leave_no_pixels() {
        let outside = D2D_RECT_F {
            left: 10.0,
            top: 900.0,
            right: 50.0,
            bottom: 940.0,
        };
        assert!(merged(pixel_rects(&[outside], 1.5, (300, 300))).is_empty());
    }

    #[test]
    fn merged_areas_cost_no_more_than_apart() {
        let r = |l, t, w, h| RECT {
            left: l,
            top: t,
            right: l + w,
            bottom: t + h,
        };
        // Overlapping ones become one; distant ones stay apart.
        let m = merged(vec![r(0, 0, 10, 10), r(5, 5, 10, 10), r(100, 100, 5, 5)]);
        assert_eq!(m.len(), 2);
        assert!(m.contains(&r(0, 0, 15, 15)));
        // Never more than MAX_AREAS.
        let many: Vec<RECT> = (0..20).map(|i| r(i * 50, 0, 10, 10)).collect();
        assert!(merged(many).len() <= MAX_AREAS);
    }

    fn ltrb(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    /// True when `a` and `b` overlap or share an edge.
    fn touching(a: &RECT, b: &RECT) -> bool {
        a.left <= b.right && b.left <= a.right && a.top <= b.bottom && b.top <= a.bottom
    }

    /// `merged` before the sweep (a containment pass over every kept
    /// rectangle, then a search over every pair per merge, and past 256 the
    /// box around them all): the oracle of few rectangles and the
    /// benchmark's baseline.
    fn merged_before(mut rects: Vec<RECT>) -> Vec<RECT> {
        let area = |r: &RECT| i64::from(r.right - r.left) * i64::from(r.bottom - r.top);
        let union = |a: &RECT, b: &RECT| RECT {
            left: a.left.min(b.left),
            top: a.top.min(b.top),
            right: a.right.max(b.right),
            bottom: a.bottom.max(b.bottom),
        };
        rects.sort_unstable_by_key(|r| std::cmp::Reverse(area(r)));
        let mut kept: Vec<RECT> = Vec::with_capacity(rects.len());
        for r in rects {
            let inside = |k: &RECT| {
                k.left <= r.left && k.top <= r.top && k.right >= r.right && k.bottom >= r.bottom
            };
            if !kept.iter().any(inside) {
                kept.push(r);
            }
        }
        let mut rects = kept;
        if rects.len() > 256 {
            let all = rects.iter().skip(1).fold(rects[0], |a, b| union(&a, b));
            return vec![all];
        }
        loop {
            let mut best: Option<(usize, usize, i64)> = None;
            for i in 0..rects.len() {
                for j in i + 1..rects.len() {
                    let growth =
                        area(&union(&rects[i], &rects[j])) - area(&rects[i]) - area(&rects[j]);
                    if best.is_none_or(|(_, _, g)| growth < g) {
                        best = Some((i, j, growth));
                    }
                }
            }
            match best {
                Some((i, j, growth))
                    if growth <= 0 || rects.len() > MAX_AREAS || touching(&rects[i], &rects[j]) =>
                {
                    let u = union(&rects[i], &rects[j]);
                    rects.swap_remove(j);
                    rects[i] = u;
                }
                _ => {
                    let touch = (0..rects.len())
                        .flat_map(|i| (i + 1..rects.len()).map(move |j| (i, j)))
                        .find(|&(i, j)| touching(&rects[i], &rects[j]));
                    let Some((i, j)) = touch else {
                        return rects;
                    };
                    let u = union(&rects[i], &rects[j]);
                    rects.swap_remove(j);
                    rects[i] = u;
                }
            }
        }
    }

    /// A xorshift generator: random rectangles without a crate, the same on
    /// every run.
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: i32) -> i32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            ((self.0 >> 33) % n as u64) as i32
        }

        /// `count` rectangles with sides of up to `max` pixels in a window
        /// of `size`.
        fn rects(&mut self, count: usize, size: (i32, i32), max: i32) -> Vec<RECT> {
            (0..count)
                .map(|_| {
                    let (w, h) = (1 + self.below(max), 1 + self.below(max));
                    let (l, t) = (self.below(size.0 - w + 1), self.below(size.1 - h + 1));
                    ltrb(l, t, l + w, t + h)
                })
                .collect()
        }
    }

    /// The pixels `rects` cover, overlaps counted twice.
    fn pixels(rects: &[RECT]) -> i64 {
        rects
            .iter()
            .map(|r| i64::from(r.right - r.left) * i64::from(r.bottom - r.top))
            .sum()
    }

    fn sorted(mut rects: Vec<RECT>) -> Vec<RECT> {
        rects.sort_unstable_by_key(|r| (r.left, r.top, r.right, r.bottom));
        rects
    }

    #[test]
    fn merged_areas_cover_the_damage_apart_and_few() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        for count in [0, 1, 2, 5, 24, 25, 64, 65, 300, 3000] {
            for max in [8, 64, 400] {
                let input = rng.rects(count, (1920, 1080), max);
                let out = merged(input.clone());
                assert!(
                    out.len() <= MAX_AREAS,
                    "{count} x {max}: {} areas",
                    out.len()
                );
                for r in &input {
                    assert!(
                        out.iter().any(|o| o.left <= r.left
                            && o.top <= r.top
                            && o.right >= r.right
                            && o.bottom >= r.bottom),
                        "{r:?} is not covered: {out:?}"
                    );
                }
                for (i, a) in out.iter().enumerate() {
                    assert!(
                        !out[i + 1..].iter().any(|b| touching(a, b)),
                        "{a:?} touches another: {out:?}"
                    );
                    // In the window: `Present1`'s rectangles lie in the buffer.
                    assert!(a.left >= 0 && a.top >= 0 && a.right <= 1920 && a.bottom <= 1080);
                }
            }
        }
    }

    /// Up to [`MAX_AREAS`] rectangles, only those that touch are joined, as
    /// the pairwise merge did.
    #[test]
    fn merged_areas_of_few_rectangles_are_as_before() {
        let mut rng = Rng(7);
        for _ in 0..500 {
            let count = 1 + rng.below(MAX_AREAS as i32) as usize;
            let input = rng.rects(count, (400, 300), 60);
            assert_eq!(sorted(merged(input.clone())), sorted(merged_before(input)));
        }
    }

    /// A box that grows may meet a rectangle the sweep has passed: the next
    /// pass joins them.
    #[test]
    fn a_grown_box_joins_what_the_sweep_left_behind() {
        let passed = ltrb(0, 0, 5, 10);
        let apart = ltrb(2, 100, 20, 110);
        let bridge = ltrb(6, 0, 8, 200);
        assert_eq!(
            coalesced(vec![passed, apart, bridge]),
            vec![ltrb(0, 0, 20, 200)]
        );
        // Inside another, or the same one twice: gone.
        let outer = ltrb(10, 10, 50, 50);
        assert_eq!(
            coalesced(vec![ltrb(20, 20, 30, 30), outer, outer]),
            vec![outer]
        );
        // A shared edge touches; a pixel between does not.
        assert_eq!(
            coalesced(vec![ltrb(0, 0, 10, 10), ltrb(10, 0, 20, 10)]),
            vec![ltrb(0, 0, 20, 10)]
        );
        assert_eq!(
            coalesced(vec![ltrb(0, 0, 10, 10), ltrb(11, 0, 20, 10)]).len(),
            2
        );
    }

    /// Many areas apart are snapped to a grid rather than drawn as the box
    /// around them all: two corners of the window and many small changes
    /// near one of them leave the rest of the window out.
    #[test]
    fn many_areas_apart_stay_near_what_changed() {
        let mut input = vec![ltrb(0, 0, 10, 10), ltrb(1900, 1060, 1920, 1080)];
        // 300 dots of a pixel, 3 pixels apart, near the top left corner.
        input.extend((0..300).map(|i| {
            let (x, y) = (20 + (i % 20) * 3, 20 + (i / 20) * 3);
            ltrb(x, y, x + 1, y + 1)
        }));
        let out = merged(input);
        assert!(out.len() <= MAX_AREAS);
        assert!(pixels(&out) < 1920 * 1080 / 10, "{out:?}");
    }

    /// The damage merge before and after the sweep: a frame's few changes,
    /// scattered small ones, a ticker's cells apart, a re-sorted table's
    /// cells (each where it was and where it is) and a restyle of thousands
    /// of views. Run in release:
    /// `cargo test -p nsh-platform-windows --release --lib merged_bench -- --ignored --nocapture`.
    #[test]
    #[ignore = "a benchmark: run in release with --ignored --nocapture"]
    fn merged_bench() {
        let mut rng = Rng(0x5eed);
        // A 40 × 25 grid of 40 × 20 cells, 6 pixels apart.
        let ticker: Vec<RECT> = (0..1000)
            .map(|i| {
                let (x, y) = ((i % 40) * 46, (i / 40) * 26);
                ltrb(x, y, x + 40, y + 20)
            })
            .collect();
        // 20 columns × 50 rows of 96 × 21 cells, the rows reversed.
        let table: Vec<RECT> = (0..1000)
            .flat_map(|i| {
                let (x, row) = ((i % 20) * 96, i / 20);
                [
                    ltrb(x, row * 21, x + 96, row * 21 + 21),
                    ltrb(x, (49 - row) * 21, x + 96, (49 - row) * 21 + 21),
                ]
            })
            .collect();
        let scenarios = [
            ("a frame's few: 40", rng.rects(40, (1920, 1080), 120)),
            ("scattered: 250 small", rng.rects(250, (1920, 1080), 10)),
            ("ticker: 1,000 cells apart", ticker),
            ("table re-sorted: 2,000 cells", table),
            ("restyle: 6,000 random", rng.rects(6000, (1920, 1080), 60)),
        ];
        for (name, input) in scenarios {
            let time = |merge: fn(Vec<RECT>) -> Vec<RECT>| {
                let runs = 20;
                let start = std::time::Instant::now();
                let mut out = Vec::new();
                for _ in 0..runs {
                    out = std::hint::black_box(merge(std::hint::black_box(input.clone())));
                }
                (start.elapsed() / runs, out.len(), pixels(&out))
            };
            let (before, before_areas, before_pixels) = time(merged_before);
            let (after, after_areas, after_pixels) = time(merged);
            println!(
                "{name}: before {before:?} ({before_areas} areas, {before_pixels} px), \
                 after {after:?} ({after_areas} areas, {after_pixels} px)"
            );
        }
    }

    #[test]
    fn a_partial_frame_draws_a_backdrop_reader_whole() {
        let r = |l, t, w, h| RECT {
            left: l,
            top: t,
            right: l + w,
            bottom: t + h,
        };
        // A spinner behind part of a panel that reads what is behind it,
        // another reader over the panel's edge, and one far from both.
        let spinner = r(100, 100, 20, 20);
        let panel = r(110, 90, 200, 100);
        let over = r(300, 150, 100, 100);
        let far = r(600, 600, 50, 50);
        let drawn = with_backdrops(vec![spinner], &[far, over, panel]);
        let covered = |a: &RECT| {
            drawn.iter().any(|d| {
                d.left <= a.left && d.top <= a.top && d.right >= a.right && d.bottom >= a.bottom
            })
        };
        assert!(
            covered(&spinner) && covered(&panel) && covered(&over),
            "{drawn:?}"
        );
        assert!(!drawn.iter().any(|d| overlap(d, &far)), "{drawn:?}");
        // Rectangles that meet no reader stay as they are.
        let alone = vec![r(0, 0, 10, 10)];
        assert_eq!(with_backdrops(alone.clone(), &[panel, far]), alone);
    }

    #[test]
    fn a_reader_the_merged_areas_meet_is_drawn_whole() {
        let r = |l, t, w, h| RECT {
            left: l,
            top: t,
            right: l + w,
            bottom: t + h,
        };
        // The strip meets neither the spinner nor the panel, but the box
        // their merge draws.
        let spinner = r(0, 0, 10, 10);
        let panel = r(5, 5, 45, 45);
        let strip = r(40, 0, 20, 4);
        assert!(!overlap(&spinner, &strip) && !overlap(&panel, &strip));
        let drawn = with_backdrops(vec![spinner], &[panel, strip]);
        let covered = |a: &RECT| {
            drawn.iter().any(|d| {
                d.left <= a.left && d.top <= a.top && d.right >= a.right && d.bottom >= a.bottom
            })
        };
        assert!(covered(&panel) && covered(&strip), "{drawn:?}");
    }

    /// Views out of sight are not drawn, whether or not the views around
    /// them clip: only the window and the clips there are leave them
    /// visible. What reaches into sight is drawn: a shadow, a child
    /// placed outside its parent, a transform.
    #[test]
    fn views_out_of_sight_are_not_drawn() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        let size = (200, 200);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        // A column that does not clip, far taller than the window.
        let column = view(
            Some(&surface.root),
            2,
            ViewKind::View,
            rect(0.0, 0.0, 200.0, 2000.0),
        );
        let mut rows = Vec::new();
        for i in 0..50 {
            let row = view(
                Some(&column),
                4 + 4 * i,
                ViewKind::View,
                rect(0.0, 40.0 * i as f32, 200.0, 40.0),
            );
            row.state_mut().style.background_color = Color(0x3366_ccff);
            view(
                Some(&row),
                6 + 4 * i,
                ViewKind::View,
                rect(10.0, 10.0, 50.0, 20.0),
            );
            rows.push(row);
        }
        // The root, the column, rows 0 to 5 (row 5's antialiased edge is
        // in sight) and the cells of rows 0 to 4.
        assert_eq!(views_drawn(&surface, &gfx, size), 2 + 6 + 5);

        // Its shadow reaches in.
        let effects = Effects {
            box_shadows: vec![BoxShadow {
                blur: Points(60.0),
                color: Color::BLACK,
                ..BoxShadow::default()
            }],
            ..Effects::default()
        };
        rows[6].state_mut().style.effects = Some(std::sync::Arc::new(effects));
        assert_eq!(views_drawn(&surface, &gfx, size), 2 + 7 + 5);
        rows[6].state_mut().style.effects = None;

        // A child placed outside its row reaches in, the row does not.
        view(
            Some(&rows[20]),
            1000,
            ViewKind::View,
            rect(0.0, -750.0, 10.0, 10.0),
        );
        assert_eq!(views_drawn(&surface, &gfx, size), 2 + 6 + 5 + 1);

        // A transform moves a row in.
        rows[30]
            .state_mut()
            .style
            .transform
            .push(TransformKind::TranslateY, -1150.0);
        assert_eq!(views_drawn(&surface, &gfx, size), 2 + 6 + 5 + 1 + 2);

        // The column clips: rows 0 to 2 are in sight, and what the
        // transform and the child placed outside their rows bring in.
        column.state_mut().frame = rect(0.0, 0.0, 200.0, 100.0);
        column.state_mut().style.overflow_hidden = true;
        assert_eq!(views_drawn(&surface, &gfx, size), 2 + 3 + 3 + 1 + 2);
    }

    #[test]
    fn a_layer_covers_the_bounds_and_the_shadow() {
        let v = dot(None, 2);
        assert_eq!(area(&v), (-1.0, -1.0, 17.0, 17.0));
        // Offset (0, -3), blur 6: 1.5 blurs past the offset.
        let shadow = BoxShadow {
            offset_y: Points(-3.0),
            blur: Points(6.0),
            color: Color::BLACK,
            ..BoxShadow::default()
        };
        let effects = Effects {
            box_shadows: vec![shadow],
            ..Effects::default()
        };
        v.state_mut().style.effects = Some(std::sync::Arc::new(effects));
        assert_eq!(area(&v), (-13.0, -13.0, 29.0, 29.0));
    }

    #[test]
    fn a_layer_covers_what_the_children_draw() {
        let parent = view(None, 2, ViewKind::View, rect(0.0, 0.0, 100.0, 100.0));
        let a = view(
            Some(&parent),
            4,
            ViewKind::View,
            rect(80.0, 90.0, 40.0, 20.0),
        );
        let b = view(Some(&parent), 6, ViewKind::View, rect(0.0, 0.0, 10.0, 10.0));
        b.state_mut()
            .style
            .transform
            .push(TransformKind::TranslateX, -50.0);
        assert_eq!(area(&parent), (-51.0, -1.0, 121.0, 111.0));

        // Hidden children draw nothing.
        a.state_mut().style.hidden = true;
        assert_eq!(area(&parent), (-51.0, -1.0, 101.0, 101.0));

        // Clipped children stay inside.
        a.state_mut().style.hidden = false;
        parent.state_mut().style.overflow_hidden = true;
        assert_eq!(area(&parent), (-1.0, -1.0, 101.0, 101.0));
    }

    #[test]
    fn a_shader_effect_paints_its_overflow() {
        let surface = Surface::new(Default::default());
        surface.without_shader_renderer();
        let v = view(
            Some(&surface.root),
            2,
            ViewKind::View,
            rect(0.0, 0.0, 16.0, 16.0),
        );
        let shader = nsh_core::shader::Shader::compile(
            "fn shade(uv: vec2f) -> vec4f { return sample_content(uv); }",
        )
        .expect("a shader");
        let layer = nsh_core::shader::ShaderLayer::new(shader, &[], &mut Vec::new())
            .with_role(nsh_core::shader::ShaderRole::Effect)
            .with_overflow(Points(8.0));
        crate::shader::set(&surface, &v, Some(std::sync::Arc::new(layer)));
        // Where it was painted, drawn again when it moves: its frames too.
        let a = own_area(&v.state());
        assert_eq!((a.left, a.top, a.right, a.bottom), (-9.0, -9.0, 25.0, 25.0));
        assert_eq!(area(&v), (-9.0, -9.0, 25.0, 25.0));
    }

    /// An item drawn only inside its rectangle (a native component).
    struct Bounded;

    impl crate::view::Hosted for Bounded {
        fn draw(&self, _cx: &mut DrawCx<'_>, _size: (f32, f32)) {}

        fn clips_to_bounds(&self) -> bool {
            true
        }
    }

    /// A native component drawing in its view: what its view draws is
    /// known, so its redraw draws only there, not the whole window, and a
    /// late redraw after unmount leaves the window untouched.
    #[test]
    fn a_view_hosting_a_bounded_item_redraws_only_its_area() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        let size = (400, 300);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        surface.apply(&nsh_core::MountBatch {
            items: vec![
                nsh_core::MountItem::Create {
                    id: 2,
                    kind: ViewKind::View,
                },
                nsh_core::MountItem::Insert {
                    parent: nsh_core::ROOT_ID,
                    child: 2,
                    before: None,
                },
                nsh_core::MountItem::Frame {
                    id: 2,
                    frame: rect(10.0, 10.0, 100.0, 60.0),
                },
            ],
        });
        let monitor = surface.view(2).expect("the view");
        let item: Rc<dyn crate::view::Hosted> = Rc::new(Bounded);
        monitor.set_native(&item, rect(0.0, 0.0, 100.0, 60.0));
        assert_eq!(area(&monitor), (-1.0, -1.0, 101.0, 61.0));
        let back = target(&gfx, size);
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        let _ = surface.take_damage();

        crate::native::redraw_view(&surface, 2);
        let damage = surface.take_damage().expect("the view's area alone");
        assert!(!damage.is_empty());
        for d in &damage {
            assert!(
                d.left >= 8.0 && d.top >= 8.0 && d.right <= 112.0 && d.bottom <= 72.0,
                "{damage:?}"
            );
        }

        // A redraw for an unmounted node is a no-op: it neither triggers a
        // whole-window invalidation nor adds damage.
        let whole_before = surface.whole_change();
        let sentinel = crate::view::WindowRect {
            left: 1.0,
            top: 2.0,
            right: 3.0,
            bottom: 4.0,
        };
        surface.invalidate_area(sentinel);
        crate::native::redraw_view(&surface, 999);
        assert_eq!(surface.whole_change(), whole_before);
        assert_eq!(
            surface.take_damage(),
            Some(vec![sentinel]),
            "unmounted redraw must not invalidate the whole window or add damage"
        );
    }

    #[test]
    fn a_layer_is_unbounded_when_the_area_is_not_known() {
        let parent = view(None, 2, ViewKind::View, rect(0.0, 0.0, 100.0, 100.0));
        let child = view(Some(&parent), 4, ViewKind::View, rect(0.0, 0.0, 50.0, 50.0));
        {
            let mut s = child.state_mut();
            s.style.transform.push(TransformKind::Perspective, 300.0);
            s.style.transform.push(TransformKind::RotateY, 60.0);
        }
        assert!(drawn_area(&parent).is_none());
    }

    /// The painted extent (x0, y0, x1, y1) in pixels of what is red.
    fn red_extent(data: &[u8], size: (u32, u32)) -> Option<(u32, u32, u32, u32)> {
        let mut out: Option<(u32, u32, u32, u32)> = None;
        for y in 0..size.1 {
            for x in 0..size.0 {
                let i = ((y * size.0 + x) * 4) as usize;
                let (b, g, r) = (data[i], data[i + 1], data[i + 2]);
                if r > 180 && g < 100 && b < 100 {
                    out = Some(match out {
                        None => (x, y, x + 1, y + 1),
                        Some((a, b, c, d)) => (a.min(x), b.min(y), c.max(x + 1), d.max(y + 1)),
                    });
                }
            }
        }
        out
    }

    /// A dashed border on one side draws only that side: the sides without
    /// a border show no dashes of it.
    #[test]
    fn a_dashed_border_on_one_side_draws_only_that_side() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        for scale in [1.0f32, 2.0] {
            let size = ((120.0 * scale).ceil() as u32, (80.0 * scale).ceil() as u32);
            let surface = Surface::new(Default::default());
            surface.resized(size, scale);
            let root = surface.root.clone();
            let line = view(
                Some(&root),
                2,
                ViewKind::View,
                rect(10.0, 10.0, 100.0, 60.0),
            );
            {
                let mut s = line.state_mut();
                s.style.borders.widths.left = Points(2.0);
                s.style.borders.colors = [Color(0xff0000ff); 4];
                s.style.borders.style = nsh_core::BorderStyle::Dashed;
            }
            let into = target(&gfx, size);
            draw_into(&surface, &gfx, &into, scale, false, None, None, None).unwrap();
            let (x0, _, x1, _) =
                red_extent(&read(&gfx, &into, size), size).expect("the left side is drawn");
            assert!(
                x0 as f32 >= 10.0 * scale - 1.0 && x1 as f32 <= 12.0 * scale + 1.0,
                "scale {scale}: red from x {x0} to {x1}"
            );
        }
    }

    /// Reads the green channel of pixel `(x, y)` in a BGRA bitmap of width `w`:
    /// with a white border or outline over a black root, 0 is background, 255 is
    /// full coverage, and any value in between is fractional antialiasing fringe.
    fn coverage_at(pixels: &[u8], w: u32, x: u32, y: u32) -> u8 {
        pixels[((y * w + x) * 4 + 1) as usize]
    }

    /// Uniform solid borders snap to whole device pixels across fractional
    /// Windows DPI scales (125%, 150%, 175%) with full coverage on every
    /// border row/column and zero inner antialiasing fringe.
    #[test]
    fn uniform_border_snaps_to_whole_device_pixels() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        let cases: &[(f32, f32, u32)] = &[
            (1.0, 1.0, 1),
            (1.0, 1.25, 1),
            (1.0, 1.5, 1),
            (1.0, 1.75, 1),
            (1.0, 2.0, 2),
            (0.5, 1.25, 1),
            (0.5, 1.5, 1),
            (2.0, 1.25, 2),
            (2.0, 1.5, 3),
            (2.0 / 1.5, 1.5, 2),
        ];
        for &(bw, scale, expected_px) in cases {
            // 12, 60, and 84 multiply to exact integer pixels at every scale
            // in `cases` (multiples of 0.25).
            let size = ((84.0 * scale).round() as u32, (84.0 * scale).round() as u32);
            let surface = Surface::new(Default::default());
            surface.resized(size, scale);
            surface.root.state_mut().style.background_color = Color::BLACK;
            let card = view(
                Some(&surface.root),
                2,
                ViewKind::View,
                rect(12.0, 12.0, 60.0, 60.0),
            );
            {
                let mut s = card.state_mut();
                s.style.borders.widths = Edges::all(Points(bw));
                s.style.borders.colors = [Color(0xffff_ffff); 4];
            }
            let into = target(&gfx, size);
            draw_into(&surface, &gfx, &into, scale, false, None, None, None).unwrap();
            let px = read(&gfx, &into, size);

            let o = (12.0 * scale).round() as u32;
            let len = (60.0 * scale).round() as u32;
            let mid = o + len / 2;

            // Outside all four edges is completely clear.
            assert_eq!(
                coverage_at(&px, size.0, mid, o - 1),
                0,
                "top out bw={bw} s={scale}"
            );
            assert_eq!(
                coverage_at(&px, size.0, mid, o + len),
                0,
                "bottom out bw={bw} s={scale}"
            );
            assert_eq!(
                coverage_at(&px, size.0, o - 1, mid),
                0,
                "left out bw={bw} s={scale}"
            );
            assert_eq!(
                coverage_at(&px, size.0, o + len, mid),
                0,
                "right out bw={bw} s={scale}"
            );

            // Every snapped border row/column has full coverage.
            for i in 0..expected_px {
                assert_eq!(
                    coverage_at(&px, size.0, mid, o + i),
                    255,
                    "top[{i}] bw={bw} s={scale}"
                );
                assert_eq!(
                    coverage_at(&px, size.0, mid, o + len - 1 - i),
                    255,
                    "bottom[{i}] bw={bw} s={scale}"
                );
                assert_eq!(
                    coverage_at(&px, size.0, o + i, mid),
                    255,
                    "left[{i}] bw={bw} s={scale}"
                );
                assert_eq!(
                    coverage_at(&px, size.0, o + len - 1 - i, mid),
                    255,
                    "right[{i}] bw={bw} s={scale}"
                );
            }

            // Immediately inside all four edges is completely clear (no AA fringe).
            assert_eq!(
                coverage_at(&px, size.0, mid, o + expected_px),
                0,
                "top inner fringe bw={bw} s={scale}"
            );
            assert_eq!(
                coverage_at(&px, size.0, mid, o + len - 1 - expected_px),
                0,
                "bottom inner fringe bw={bw} s={scale}"
            );
            assert_eq!(
                coverage_at(&px, size.0, o + expected_px, mid),
                0,
                "left inner fringe bw={bw} s={scale}"
            );
            assert_eq!(
                coverage_at(&px, size.0, o + len - 1 - expected_px, mid),
                0,
                "right inner fringe bw={bw} s={scale}"
            );
        }
    }

    /// Per-side dividers, circular rounded borders, and continuous-corner
    /// borders all snap cleanly to whole device pixels at 125% and 150%.
    #[test]
    fn per_side_and_rounded_borders_snap_to_whole_device_pixels() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        for scale in [1.25f32, 1.5] {
            let size = ((84.0 * scale).round() as u32, (84.0 * scale).round() as u32);
            let o = (12.0 * scale).round() as u32;
            let len = (60.0 * scale).round() as u32;
            let mid = o + len / 2;

            // Single-side 1pt bottom divider (geometry ring path).
            {
                let surface = Surface::new(Default::default());
                surface.resized(size, scale);
                surface.root.state_mut().style.background_color = Color::BLACK;
                let row = view(
                    Some(&surface.root),
                    2,
                    ViewKind::View,
                    rect(12.0, 12.0, 60.0, 60.0),
                );
                {
                    let mut s = row.state_mut();
                    s.style.borders.widths.bottom = Points(1.0);
                    s.style.borders.colors = [Color(0xffff_ffff); 4];
                }
                let into = target(&gfx, size);
                draw_into(&surface, &gfx, &into, scale, false, None, None, None).unwrap();
                let px = read(&gfx, &into, size);
                assert_eq!(
                    coverage_at(&px, size.0, mid, o + len - 1),
                    255,
                    "divider s={scale}"
                );
                assert_eq!(
                    coverage_at(&px, size.0, mid, o + len - 2),
                    0,
                    "divider fringe s={scale}"
                );
                assert_eq!(
                    coverage_at(&px, size.0, mid, o + len),
                    0,
                    "divider out s={scale}"
                );
                assert_eq!(
                    coverage_at(&px, size.0, mid, o),
                    0,
                    "divider top clear s={scale}"
                );
            }

            // Uniform 1pt rounded border (circular `DrawRoundedRectangle` and
            // continuous-corner ring path).
            for continuous in [false, true] {
                let surface = Surface::new(Default::default());
                surface.resized(size, scale);
                surface.root.state_mut().style.background_color = Color::BLACK;
                let card = view(
                    Some(&surface.root),
                    2,
                    ViewKind::View,
                    rect(12.0, 12.0, 60.0, 60.0),
                );
                {
                    let mut s = card.state_mut();
                    s.style.border_radius = Points(10.0);
                    s.style.continuous_corners = continuous;
                    s.style.borders.widths = Edges::all(Points(1.0));
                    s.style.borders.colors = [Color(0xffff_ffff); 4];
                }
                let into = target(&gfx, size);
                draw_into(&surface, &gfx, &into, scale, false, None, None, None).unwrap();
                let px = read(&gfx, &into, size);
                assert_eq!(
                    coverage_at(&px, size.0, mid, o),
                    255,
                    "rounded top continuous={continuous} s={scale}"
                );
                assert_eq!(
                    coverage_at(&px, size.0, mid, o + 1),
                    0,
                    "rounded top fringe continuous={continuous} s={scale}"
                );
                assert_eq!(
                    coverage_at(&px, size.0, mid, o + len - 1),
                    255,
                    "rounded bottom continuous={continuous} s={scale}"
                );
                assert_eq!(
                    coverage_at(&px, size.0, mid, o + len - 2),
                    0,
                    "rounded bottom fringe continuous={continuous} s={scale}"
                );
            }
        }
    }

    /// Outlines snap both width and offset to whole device pixels, keeping
    /// zero-offset, positive-offset, and flush inset (`offset == -width`)
    /// outlines free of subpixel fringe at 125% and 150%.
    #[test]
    fn outline_snaps_width_and_offset_to_whole_device_pixels() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        // (width_pt, offset_pt, scale, expected_outer_from_top_signed, expected_width_px)
        let cases: &[(f32, f32, f32, i32, u32)] = &[
            // 1pt outline, 0 offset -> 1px outside box edge.
            (1.0, 0.0, 1.25, -1, 1),
            (1.0, 0.0, 1.5, -1, 1),
            // 1pt outline, 2pt offset -> 2px gap at 1.25x, 3px gap at 1.5x.
            (1.0, 2.0, 1.25, -3, 1),
            (1.0, 2.0, 1.5, -4, 1),
            // 2pt outline, -2pt offset -> flush inset starting at box edge 0.
            (2.0, -2.0, 1.25, 0, 2),
            (2.0, -2.0, 1.5, 0, 3),
        ];
        for &(ow, off, scale, outer_dy, expected_px) in cases {
            let size = ((84.0 * scale).round() as u32, (84.0 * scale).round() as u32);
            let surface = Surface::new(Default::default());
            surface.resized(size, scale);
            surface.root.state_mut().style.background_color = Color::BLACK;
            let card = view(
                Some(&surface.root),
                2,
                ViewKind::View,
                rect(12.0, 12.0, 60.0, 60.0),
            );
            {
                let mut s = card.state_mut();
                s.style.outline.width = Points(ow);
                s.style.outline.offset = Points(off);
                s.style.outline.color = Color(0xffff_ffff);
            }
            let into = target(&gfx, size);
            draw_into(&surface, &gfx, &into, scale, false, None, None, None).unwrap();
            let px = read(&gfx, &into, size);

            let o = (12.0 * scale).round() as i32;
            let len = (60.0 * scale).round() as u32;
            let mid = (o as u32) + len / 2;
            let start_y = (o + outer_dy) as u32;

            assert_eq!(
                coverage_at(&px, size.0, mid, start_y - 1),
                0,
                "outline outer fringe w={ow} off={off} s={scale}"
            );
            for i in 0..expected_px {
                assert_eq!(
                    coverage_at(&px, size.0, mid, start_y + i),
                    255,
                    "outline[{i}] w={ow} off={off} s={scale}"
                );
            }
            assert_eq!(
                coverage_at(&px, size.0, mid, start_y + expected_px),
                0,
                "outline inner fringe w={ow} off={off} s={scale}"
            );
        }
    }

    /// An inset shadow's padding box aligns flush with the snapped border's
    /// inner edge at fractional scales (no gap or subpixel blend at the join).
    #[test]
    fn inset_shadow_aligns_flush_with_snapped_border() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        for scale in [1.25f32, 1.5] {
            let size = ((84.0 * scale).round() as u32, (84.0 * scale).round() as u32);
            let surface = Surface::new(Default::default());
            surface.resized(size, scale);
            surface.root.state_mut().style.background_color = Color::BLACK;
            let card = view(
                Some(&surface.root),
                2,
                ViewKind::View,
                rect(12.0, 12.0, 60.0, 60.0),
            );
            {
                let mut s = card.state_mut();
                s.style.borders.widths = Edges::all(Points(1.0));
                s.style.borders.colors = [Color(0x00ff_00ff); 4];
                s.style.effects = Some(std::sync::Arc::new(Effects {
                    box_shadows: vec![BoxShadow {
                        inset: true,
                        offset_y: Points(4.0),
                        blur: Points::ZERO,
                        color: Color(0xff00_00ff),
                        ..BoxShadow::default()
                    }],
                    ..Effects::default()
                }));
            }
            let into = target(&gfx, size);
            draw_into(&surface, &gfx, &into, scale, false, None, None, None).unwrap();
            let px = read(&gfx, &into, size);

            let o = (12.0 * scale).round() as u32;
            let len = (60.0 * scale).round() as u32;
            let mid = o + len / 2;
            let bgr = |y: u32| {
                let i = ((y * size.0 + mid) * 4) as usize;
                (px[i], px[i + 1], px[i + 2])
            };
            // Row `o` is the 1px green border; row `o + 1` is immediately
            // full red from the inset shadow with zero green fringe or gap.
            assert_eq!(bgr(o), (0, 255, 0), "border row s={scale}");
            assert_eq!(bgr(o + 1), (0, 0, 255), "inset shadow row s={scale}");
        }
    }

    #[test]
    fn a_tinted_image_fills_its_frame_at_any_scale() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        for scale in [1.0f32, 1.25, 1.75, 2.0] {
            for (transformed, faded) in [(false, false), (true, false), (false, true)] {
                let size = ((60.0 * scale).ceil() as u32, (60.0 * scale).ceil() as u32);
                let surface = Surface::new(Default::default());
                surface.resized(size, scale);
                let root = surface.root.clone();
                let button = view(Some(&root), 2, ViewKind::View, rect(10.0, 10.0, 40.0, 40.0));
                button.state_mut().style.background_color = Color(0xddddddff);
                if transformed {
                    let mut s = button.state_mut();
                    s.style.transform.push(TransformKind::TranslateY, -1.0);
                }
                if faded {
                    // Drawn through a layer: the icon still shows red
                    // enough over the light background.
                    button.state_mut().style.opacity = 0.9;
                }
                let icon = view(
                    Some(&button),
                    4,
                    ViewKind::Image,
                    rect(11.0, 11.0, 18.0, 18.0),
                );
                {
                    let mut s = icon.state_mut();
                    s.style.tint_color = Some(Color(0xff0000ff));
                    s.image = Some(crate::image::ImageState::loaded_for_test(
                        (18.0 * scale).ceil() as u32,
                        18.0,
                    ));
                }
                let into = target(&gfx, size);
                draw_into(&surface, &gfx, &into, scale, false, None, None, None).unwrap();
                let got = red_extent(&read(&gfx, &into, size), size);
                let dy = if transformed { -1.0 } else { 0.0 };
                let want = (
                    (21.0 * scale).round(),
                    ((21.0 + dy) * scale).round(),
                    (39.0 * scale).round(),
                    ((39.0 + dy) * scale).round(),
                );
                eprintln!(
                    "scale {scale} transformed {transformed} faded {faded}: got {got:?} want {want:?}"
                );
                let (x0, y0, x1, y1) = got.expect("the icon is drawn");
                for (g, w) in [(x0, want.0), (y0, want.1), (x1, want.2), (y1, want.3)] {
                    assert!(
                        (g as f32 - w).abs() <= 1.0,
                        "scale {scale}: {got:?} vs {want:?}"
                    );
                }
            }
        }
    }

    /// An opaque target bitmap (`D2D1_ALPHA_MODE_IGNORE`), matching a regular
    /// window's swap chain back buffer.
    fn opaque_target(gfx: &Gfx, size: (u32, u32)) -> ID2D1Bitmap1 {
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let size = D2D_SIZE_U {
            width: size.0,
            height: size.1,
        };
        // SAFETY: a COM call on the live context.
        unsafe { gfx.dc.CreateBitmap(size, None, 0, &props) }.unwrap()
    }

    fn read_opaque(gfx: &Gfx, bitmap: &ID2D1Bitmap1, size: (u32, u32)) -> Vec<u8> {
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        // SAFETY: COM calls on live bitmaps; the mapped memory is copied
        // before `Unmap`.
        unsafe {
            let cpu = gfx
                .dc
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: size.0,
                        height: size.1,
                    },
                    None,
                    0,
                    &props,
                )
                .unwrap();
            cpu.CopyFromBitmap(None, bitmap, None).unwrap();
            let mapped = cpu.Map(D2D1_MAP_OPTIONS_READ).unwrap();
            let mut out = Vec::with_capacity((size.0 * size.1 * 4) as usize);
            for row in 0..size.1 {
                let start = mapped.bits.add((row * mapped.pitch) as usize);
                out.extend_from_slice(std::slice::from_raw_parts(start, (size.0 * 4) as usize));
            }
            cpu.Unmap().unwrap();
            out
        }
    }

    /// Text inside an opaque rounded-clip container (`overflow: hidden` +
    /// `borderRadius`) renders identically to unclipped text in its interior,
    /// grayscale-antialiased with no color fringes.
    #[test]
    fn rounded_clip_on_opaque_target_matches_unclipped_text() {
        use nsh_core::{AttributedText, ResolvedTextStyle, TextEngine, TextSpan};
        let Ok(gfx) = gfx::get() else {
            return;
        };
        let size = (260, 80);
        let engine = crate::text::DWriteTextEngine::new(crate::text::ui_family());
        let style = ResolvedTextStyle {
            font_size: Points(14.0),
            color: Color::BLACK,
            ..Default::default()
        };
        let label = "Grayscale inside rounded card";
        let text = std::sync::Arc::new(AttributedText {
            text: label.into(),
            spans: vec![TextSpan {
                start: 0,
                end: label.encode_utf16().count() as u32,
                style,
            }],
            ..Default::default()
        });
        let prepared = engine.prepare(&text);
        let measured = engine.measure(&prepared, None);
        let layout = engine.layout(&prepared, measured);
        let white = Color::rgba(255, 255, 255, 255);

        let make_scene = |rounded_clip: bool| {
            let surface = Surface::new(Default::default());
            surface.resized(size, 1.0);
            let card = view(
                Some(&surface.root),
                2,
                ViewKind::View,
                rect(8.0, 8.0, 244.0, 64.0),
            );
            {
                let mut s = card.state_mut();
                s.style.background_color = white;
                if rounded_clip {
                    s.style.overflow_hidden = true;
                    s.style.border_radius = Points(12.0);
                }
            }
            let tv = view(
                Some(&card),
                4,
                ViewKind::Text,
                rect(16.0, 18.0, measured.width.0, measured.height.0),
            );
            crate::text::set(&tv, &text, &layout, Bounds::new(Point::default(), measured));
            let into = opaque_target(&gfx, size);
            draw_into(&surface, &gfx, &into, 1.0, false, None, None, None).unwrap();
            read_opaque(&gfx, &into, size)
        };

        let unclipped = make_scene(false);
        let clipped = make_scene(true);
        // Compare the text interior (well inside the 12px rounded corners).
        let mut diffs = 0usize;
        let mut ink = 0usize;
        let mut fringe = 0usize;
        for y in 24..54 {
            for x in 24..220 {
                let i = ((y * size.0 + x) * 4) as usize;
                let a = &unclipped[i..i + 3];
                let b = &clipped[i..i + 3];
                if a != b {
                    diffs += 1;
                }
                if b[0] < 245 || b[1] < 245 || b[2] < 245 {
                    ink += 1;
                    if (i32::from(b[0]) - i32::from(b[1])).abs() > 4
                        || (i32::from(b[1]) - i32::from(b[2])).abs() > 4
                    {
                        fringe += 1;
                    }
                }
            }
        }
        assert_eq!(diffs, 0, "rounded clip altered interior text pixels");
        assert!(ink > 0, "expected rendered text pixels");
        assert_eq!(fringe, 0, "expected grayscale text inside rounded clip");
    }

    /// A multi-rect partial frame on an opaque target (which clips through
    /// `push_clip_geometry`) renders text identically to a whole frame,
    /// avoiding text flickering when several areas redraw.
    #[test]
    fn multi_rect_partial_frame_matches_whole_frame_for_text_on_opaque_target() {
        use nsh_core::{AttributedText, ResolvedTextStyle, TextEngine, TextSpan};
        let Ok(gfx) = gfx::get() else {
            return;
        };
        let size = (260, 100);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        let panel = view(
            Some(&surface.root),
            2,
            ViewKind::View,
            rect(0.0, 0.0, 260.0, 100.0),
        );
        panel.state_mut().style.background_color = Color::rgba(255, 255, 255, 255);
        let engine = crate::text::DWriteTextEngine::new(crate::text::ui_family());
        let style = ResolvedTextStyle {
            font_size: Points(14.0),
            color: Color::BLACK,
            ..Default::default()
        };
        let label = "Partial frame text fidelity";
        let text = std::sync::Arc::new(AttributedText {
            text: label.into(),
            spans: vec![TextSpan {
                start: 0,
                end: label.encode_utf16().count() as u32,
                style,
            }],
            ..Default::default()
        });
        let prepared = engine.prepare(&text);
        let measured = engine.measure(&prepared, None);
        let layout = engine.layout(&prepared, measured);
        let tv = view(
            Some(&panel),
            4,
            ViewKind::Text,
            rect(12.0, 12.0, measured.width.0, measured.height.0),
        );
        crate::text::set(&tv, &text, &layout, Bounds::new(Point::default(), measured));

        let whole = opaque_target(&gfx, size);
        draw_into(&surface, &gfx, &whole, 1.0, false, None, None, None).unwrap();

        let partial = opaque_target(&gfx, size);
        draw_into(&surface, &gfx, &partial, 1.0, false, None, None, None).unwrap();
        let areas = [
            rect_f(0.0, 0.0, 240.0, 44.0),
            rect_f(10.0, 60.0, 60.0, 24.0),
        ];
        draw_into(
            &surface,
            &gfx,
            &partial,
            1.0,
            false,
            None,
            Some(&areas),
            None,
        )
        .unwrap();

        assert_eq!(
            read_opaque(&gfx, &whole, size),
            read_opaque(&gfx, &partial, size)
        );
    }

    #[test]
    fn rounded_geometry_cache_reuses_and_clears_on_device_loss() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        clear_geometry_cache();
        let box_rect = rect(0.0, 0.0, 120.0, 40.0);
        let a = rounded_geometry(&gfx, box_rect, CornerRadii::all(Points(8.0))).unwrap();
        let b = rounded_geometry(&gfx, box_rect, CornerRadii::all(Points(8.0))).unwrap();
        assert_eq!(a.as_raw(), b.as_raw());
        assert_eq!(rounded_geometry_cache_len(), 1);
        let c = rounded_geometry(
            &gfx,
            box_rect,
            CornerRadii::circular([8.0, 4.0, 8.0, 4.0].map(Points).into()),
        )
        .unwrap();
        assert_ne!(a.as_raw(), c.as_raw());
        assert_eq!(rounded_geometry_cache_len(), 2);
        gfx::lost();
        assert_eq!(rounded_geometry_cache_len(), 0);
    }

    /// Cycling `MAX_GEOMETRY_CACHE + 1` (513) unique rounded shapes must not
    /// suffer clear-all / pure-LRU 0% thrashing while remaining strictly
    /// bounded at `MAX_GEOMETRY_CACHE`.
    #[test]
    fn rounded_geometry_cache_avoids_thrashing_at_513_cycle() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        let shapes: Vec<(Bounds<Points>, CornerRadii)> = (0..=MAX_GEOMETRY_CACHE)
            .map(|i| {
                (
                    rect(0.0, 0.0, 80.0 + i as f32, 32.0),
                    CornerRadii::all(Points(8.0)),
                )
            })
            .collect();
        clear_geometry_cache();
        // Warmup round fills cache to capacity.
        for &(b, r) in &shapes {
            assert!(rounded_geometry(&gfx, b, r).is_some());
        }
        assert_eq!(rounded_geometry_cache_len(), MAX_GEOMETRY_CACHE);
        reset_rounded_geometry_cache_stats();
        for _ in 0..8 {
            for &(b, r) in &shapes {
                assert!(rounded_geometry(&gfx, b, r).is_some());
            }
        }
        assert_eq!(rounded_geometry_cache_len(), MAX_GEOMETRY_CACHE);
        let (hits, misses) = rounded_geometry_cache_stats();
        let total = hits + misses;
        let hit_rate = hits as f64 / total.max(1) as f64;
        assert!(
            hit_rate >= 0.95,
            "expected >=95% hit rate on 513-item cycle, got {:.2}% (hits={hits}, misses={misses})",
            hit_rate * 100.0
        );
        clear_geometry_cache();
    }

    /// Microbenchmark comparing the bounded rounded-rectangle `ID2D1Geometry`
    /// cache across steady-state 256 shapes, cycling 513 shapes
    /// (`MAX_GEOMETRY_CACHE + 1`), hot+cold mixed workloads, and uncached
    /// creation for uniform, mixed and continuous corners.
    #[test]
    #[ignore = "microbenchmark; run with cargo test --release -p nsh-platform-windows --lib bench_rounded_geometry_cache_256_vs_513_cycle -- --ignored --nocapture"]
    fn bench_rounded_geometry_cache_256_vs_513_cycle() {
        use std::{hint::black_box, time::Instant};

        let Ok(gfx) = gfx::get() else {
            return;
        };

        let make_shapes = |count: usize, radii: CornerRadii| -> Vec<_> {
            (0..count)
                .map(|i| {
                    let w = 80.0 + (i as f32) * 0.5;
                    let h = 28.0 + ((i % 37) as f32);
                    (rect(0.0, 0.0, w, h), radii)
                })
                .collect()
        };

        const ROUNDS: usize = 50;
        let uniform = CornerRadii::all(Points(8.0));
        let mixed = CornerRadii::circular([8.0, 4.0, 12.0, 6.0].map(Points).into());
        let smooth = CornerRadii {
            continuous: true,
            ..uniform
        };
        for (label, radii) in [
            ("uniform_radii (CreateRoundedRectangleGeometry)", uniform),
            ("mixed_radii (CreatePathGeometry)", mixed),
            ("continuous (CreatePathGeometry)", smooth),
        ] {
            eprintln!("\n=== Rounded Geometry Benchmark: {label} ===");

            let shapes_256 = make_shapes(256, radii);
            clear_geometry_cache();
            for &(b, r) in &shapes_256 {
                black_box(rounded_geometry(&gfx, b, r).unwrap());
            }
            reset_rounded_geometry_cache_stats();
            let t0 = Instant::now();
            for _ in 0..ROUNDS {
                for &(b, r) in &shapes_256 {
                    black_box(rounded_geometry(&gfx, b, r).unwrap());
                }
            }
            let elapsed_256 = t0.elapsed();
            let (h256, m256) = rounded_geometry_cache_stats();
            let ops_256 = (ROUNDS * shapes_256.len()) as f64;
            eprintln!(
                "  steady_256 : {:>8.2} ms | {:>7.1} ns/op | hits={h256} misses={m256} ({:.2}% hit) | len={}",
                elapsed_256.as_secs_f64() * 1e3,
                elapsed_256.as_nanos() as f64 / ops_256,
                (h256 as f64 / (h256 + m256).max(1) as f64) * 100.0,
                rounded_geometry_cache_len(),
            );

            let shapes_513 = make_shapes(MAX_GEOMETRY_CACHE + 1, radii);
            clear_geometry_cache();
            for &(b, r) in &shapes_513 {
                black_box(rounded_geometry(&gfx, b, r).unwrap());
            }
            reset_rounded_geometry_cache_stats();
            let t1 = Instant::now();
            for _ in 0..ROUNDS {
                for &(b, r) in &shapes_513 {
                    black_box(rounded_geometry(&gfx, b, r).unwrap());
                }
            }
            let elapsed_513 = t1.elapsed();
            let (h513, m513) = rounded_geometry_cache_stats();
            let ops_513 = (ROUNDS * shapes_513.len()) as f64;
            eprintln!(
                "  cycle_513  : {:>8.2} ms | {:>7.1} ns/op | hits={h513} misses={m513} ({:.2}% hit) | len={}",
                elapsed_513.as_secs_f64() * 1e3,
                elapsed_513.as_nanos() as f64 / ops_513,
                (h513 as f64 / (h513 + m513).max(1) as f64) * 100.0,
                rounded_geometry_cache_len(),
            );

            let hot_128 = make_shapes(128, radii);
            clear_geometry_cache();
            for &(b, r) in &hot_128 {
                black_box(rounded_geometry(&gfx, b, r).unwrap());
            }
            reset_rounded_geometry_cache_stats();
            let t2 = Instant::now();
            let mut cold_id = 10_000usize;
            for _ in 0..ROUNDS {
                for &(b, r) in &hot_128 {
                    black_box(rounded_geometry(&gfx, b, r).unwrap());
                }
                for _ in 0..64 {
                    let b = rect(0.0, 0.0, 100.0 + (cold_id as f32) * 0.25, 32.0);
                    cold_id += 1;
                    black_box(rounded_geometry(&gfx, b, radii).unwrap());
                }
            }
            let elapsed_mix = t2.elapsed();
            let (hmix, mmix) = rounded_geometry_cache_stats();
            let ops_mix = (ROUNDS * (128 + 64)) as f64;
            eprintln!(
                "  hot128+cold: {:>8.2} ms | {:>7.1} ns/op | hits={hmix} misses={mmix} ({:.2}% hit) | len={}",
                elapsed_mix.as_secs_f64() * 1e3,
                elapsed_mix.as_nanos() as f64 / ops_mix,
                (hmix as f64 / (hmix + mmix).max(1) as f64) * 100.0,
                rounded_geometry_cache_len(),
            );

            let t3 = Instant::now();
            for _ in 0..ROUNDS {
                for &(b, radii) in &shapes_513 {
                    black_box(build_rounded_geometry(&gfx, b, radii.fit(b.size)).unwrap());
                }
            }
            let elapsed_uncached = t3.elapsed();
            eprintln!(
                "  uncached   : {:>8.2} ms | {:>7.1} ns/op | (no cache)",
                elapsed_uncached.as_secs_f64() * 1e3,
                elapsed_uncached.as_nanos() as f64 / ops_513,
            );
        }
        clear_geometry_cache();
    }

    #[test]
    fn offscreen_clipped_input_is_culled_without_drawing() {
        use std::cell::Cell;

        struct CountingHosted {
            draws: Rc<Cell<u32>>,
        }
        impl Hosted for CountingHosted {
            fn draw(&self, _cx: &mut DrawCx<'_>, _size: (f32, f32)) {
                self.draws.set(self.draws.get() + 1);
            }
            fn clips_to_bounds(&self) -> bool {
                true
            }
        }

        let Ok(gfx) = gfx::get() else {
            return;
        };
        let surface = Surface::new(Default::default());
        surface.resized((200, 100), 1.0);
        let offscreen = view(
            Some(&surface.root),
            2,
            ViewKind::Input,
            rect(0.0, 500.0, 160.0, 32.0),
        );
        let draws = Rc::new(Cell::new(0));
        offscreen.state_mut().natives.push(crate::view::Native {
            item: Rc::new(CountingHosted {
                draws: draws.clone(),
            }),
            rect: rect(0.0, 0.0, 160.0, 32.0),
        });
        let target = target_bitmap(&gfx.dc, (200, 100), 1.0).unwrap();
        draw_into(&surface, &gfx, &target, 1.0, false, None, None, None).unwrap();
        assert_eq!(
            draws.get(),
            0,
            "offscreen clipped hosted item must be culled"
        );

        // Moving it into the viewport draws it once.
        offscreen.state_mut().frame.origin.y = Points(20.0);
        draw_into(&surface, &gfx, &target, 1.0, false, None, None, None).unwrap();
        assert_eq!(draws.get(), 1);
    }

    #[test]
    fn swap_error_classification_and_retry_budget() {
        use windows::Win32::{
            Foundation::{D2DERR_RECREATE_TARGET, E_FAIL, E_INVALIDARG, E_OUTOFMEMORY},
            Graphics::Dxgi::{
                DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED,
                DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_DRIVER_INTERNAL_ERROR,
                DXGI_ERROR_MODE_CHANGE_IN_PROGRESS, DXGI_ERROR_NOT_CURRENTLY_AVAILABLE,
                DXGI_ERROR_WAS_STILL_DRAWING,
            },
        };

        for hr in [
            D2DERR_RECREATE_TARGET,
            DXGI_ERROR_DEVICE_REMOVED,
            DXGI_ERROR_DEVICE_RESET,
            DXGI_ERROR_DEVICE_HUNG,
            DXGI_ERROR_DRIVER_INTERNAL_ERROR,
        ] {
            let err = windows::core::Error::from_hresult(hr);
            assert!(is_device_lost(&err), "expected device loss for {hr:?}");
            assert!(!is_transient_recoverable(&err));
        }

        for hr in [
            E_OUTOFMEMORY,
            DXGI_ERROR_NOT_CURRENTLY_AVAILABLE,
            DXGI_ERROR_MODE_CHANGE_IN_PROGRESS,
        ] {
            let err = windows::core::Error::from_hresult(hr);
            assert!(!is_device_lost(&err));
            assert!(
                is_transient_recoverable(&err),
                "expected transient for {hr:?}"
            );
        }

        for hr in [
            E_FAIL,
            E_INVALIDARG,
            DXGI_ERROR_WAS_STILL_DRAWING,
            DXGI_ERROR_ACCESS_LOST,
        ] {
            let err = windows::core::Error::from_hresult(hr);
            assert!(!is_device_lost(&err));
            assert!(
                !is_transient_recoverable(&err),
                "unexpected transient for {hr:?}"
            );
        }

        let total_ms: u32 = crate::surface::RETRY_DELAYS_MS.iter().sum();
        assert!(
            total_ms >= 2_000,
            "bounded retry budget ({total_ms} ms) must span a ~2 s GPU TDR"
        );
    }

    #[test]
    fn two_window_move_clears_source_pixels_when_destination_paints_first() {
        use nsh_core::{
            Command, MountItem, ROOT_ID,
            desktop::{DesktopCommand, OpenWindow, WindowAttributes, WindowKind, WindowOptions},
        };

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        surface.root.state_mut().style.background_color = Color(0xffff_ffff);

        let mut opts = OpenWindow::default();
        opts.options = WindowOptions::new("win-b".to_string());
        opts.options.kind = WindowKind::Normal;
        opts.options.attributes = WindowAttributes::for_kind(WindowKind::Normal);
        {
            let mut m = surface.mounter.borrow_mut();
            for item in [
                MountItem::Create {
                    id: 800,
                    kind: ViewKind::Modal,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 800,
                    before: None,
                },
                MountItem::Command {
                    id: 800,
                    command: Command::Desktop(Box::new(DesktopCommand::OpenWindow(Box::new(opts)))),
                },
            ] {
                m.apply(&surface, &item);
            }
            m.end_batch(&surface);
        }
        let root_b = surface.view(800).unwrap();
        root_b.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        root_b.state_mut().style.background_color = Color(0xffff_ffff);

        let box_view = view(
            Some(&surface.root),
            801,
            ViewKind::View,
            rect(10.0, 10.0, 60.0, 60.0),
        );
        box_view.state_mut().style.background_color = Color(0xff00_00ff);

        let gfx = gfx::get().unwrap();
        let back_a = target(&gfx, (200, 200));
        let back_b = target(&gfx, (200, 200));

        // Initial full paint of both Window A and Window B.
        let _ = surface.take_damage();
        draw_into(&surface, &gfx, &back_a, 1.0, false, None, None, None).unwrap();
        draw_into(
            &surface,
            &gfx,
            &back_b,
            1.0,
            false,
            None,
            None,
            Some((&root_b, (200, 200))),
        )
        .unwrap();
        let pixel_at = |bmp: &ID2D1Bitmap1, x: usize, y: usize| -> [u8; 4] {
            let data = read(&gfx, bmp, (200, 200));
            let off = (y * 200 + x) * 4;
            [data[off], data[off + 1], data[off + 2], data[off + 3]]
        };
        assert_eq!(pixel_at(&back_a, 30, 30), [0, 0, 255, 255]);

        // Move view from Window A to Window B at a disjoint position and paint
        // Window B FIRST (updating `box_view.painted` to Window B's coords).
        box_view.unparent();
        box_view.state_mut().frame = rect(110.0, 110.0, 60.0, 60.0);
        box_view.insert_before(&root_b, None);
        draw_into(
            &surface,
            &gfx,
            &back_b,
            1.0,
            false,
            None,
            None,
            Some((&root_b, (200, 200))),
        )
        .unwrap();
        assert_eq!(pixel_at(&back_b, 130, 130), [0, 0, 255, 255]);

        // Window A drains its per-root damage and performs a partial redraw:
        // its old (10..70, 10..70) rect must be cleared to white (no red ghost).
        let dmg_a = surface
            .take_damage()
            .expect("source window retains detached old painted area");
        draw_into(
            &surface,
            &gfx,
            &back_a,
            1.0,
            false,
            None,
            Some(&dmg_a),
            None,
        )
        .unwrap();
        assert_eq!(
            pixel_at(&back_a, 30, 30),
            [255, 255, 255, 255],
            "source window must clear old pixels after cross-window move even when destination paints first"
        );
    }

    #[test]
    fn draw_session_unsets_target_and_ends_draw_on_early_drop() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        let target = target_bitmap(&gfx.dc, (32, 32), 1.0).unwrap();
        {
            let (_session, _) = DrawSession::begin(
                &gfx,
                &target,
                1.0,
                windows::Win32::Foundation::HWND::default(),
                None,
            );
            // Dropped early without `finish()`, simulating an error return.
        }
        // SAFETY: querying the target and opening a fresh draw pair on `gfx.dc`.
        unsafe {
            assert!(
                gfx.dc.GetTarget().is_err(),
                "early DrawSession drop must unset gfx.dc target"
            );
            gfx.dc.SetTarget(&target);
            gfx.dc.BeginDraw();
            let res = gfx.dc.EndDraw(None, None);
            gfx.dc.SetTarget(None);
            assert!(res.is_ok(), "gfx.dc must not remain in BeginDraw: {res:?}");
        }
    }

    fn opaque_target_at(gfx: &Gfx, size: (u32, u32), scale: f32) -> ID2D1Bitmap1 {
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0 * scale,
            dpiY: 96.0 * scale,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let size = D2D_SIZE_U {
            width: size.0,
            height: size.1,
        };
        // SAFETY: COM call on the live context.
        unsafe { gfx.dc.CreateBitmap(size, None, 0, &props) }.unwrap()
    }

    fn start_translate_x_transition(
        surface: &Rc<Surface>,
        v: &NshView,
        from_x: f32,
        to_x: f32,
        duration_ms: f32,
    ) {
        use nsh_core::{Transform, Transition, TransitionProps};
        let mut t = Transition::default();
        t.properties = TransitionProps(TransitionProps::TRANSFORM);
        t.duration = duration_ms;
        t.delay = 0.0;
        t.easing = [0.0, 0.0, 1.0, 1.0];
        t.spring = None;
        let transition = Some(t);
        let old = {
            let mut s = v.state_mut();
            s.style.transition = transition;
            s.style.transform = Transform::IDENTITY;
            let _ = s.style.transform.push(TransformKind::TranslateX, from_x);
            (*s.style).clone()
        };
        {
            let mut s = v.state_mut();
            s.style.transform = Transform::IDENTITY;
            let _ = s.style.transform.push(TransformKind::TranslateX, to_x);
        }
        crate::transition::style_changed(surface, v, &old);
        v.moved_translation_only();
    }

    fn make_text_fixture(
        label: &str,
        font_size: f32,
    ) -> (
        std::sync::Arc<nsh_core::AttributedText>,
        nsh_core::TextLayout,
        Size<Points>,
    ) {
        use nsh_core::{AttributedText, ResolvedTextStyle, TextEngine, TextSpan};
        let engine = crate::text::DWriteTextEngine::new(crate::text::ui_family());
        let style = ResolvedTextStyle {
            font_size: Points(font_size),
            color: Color::BLACK,
            ..Default::default()
        };
        let text = std::sync::Arc::new(AttributedText {
            text: label.into(),
            spans: vec![TextSpan {
                start: 0,
                end: label.encode_utf16().count() as u32,
                style,
            }],
            ..Default::default()
        });
        let prepared = engine.prepare(&text);
        let measured = engine.measure(&prepared, None);
        let layout = engine.layout(&prepared, measured);
        (text, layout, measured)
    }

    fn cleartype_enabled_on_host() -> bool {
        crate::text::rendering_params(Default::default(), 1.0)
            // SAFETY: COM call on live rendering params.
            .is_some_and(|p| unsafe {
                use windows::Win32::Graphics::DirectWrite::{
                    DWRITE_PIXEL_GEOMETRY_FLAT, DWRITE_RENDERING_MODE_ALIASED,
                };
                p.GetClearTypeLevel() > 0.0
                    && p.GetPixelGeometry() != DWRITE_PIXEL_GEOMETRY_FLAT
                    && p.GetRenderingMode() != DWRITE_RENDERING_MODE_ALIASED
            })
    }

    #[test]
    fn translating_subtree_caches_and_skips_descendant_draws() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        clear_motion_caches();
        let size = (420, 240);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        let container = view(
            Some(&surface.root),
            2,
            ViewKind::View,
            rect(0.0, 0.0, 300.0, 200.0),
        );
        {
            let mut s = container.state_mut();
            s.style.background_color = Color::rgba(255, 255, 255, 255);
            s.style.overflow_hidden = true;
        }
        let (label_text, label_layout, measured) = make_text_fixture("Cell", 12.0);
        for i in 0..200u32 {
            let col = i % 10;
            let row = i / 10;
            let x = (col * 28 + 4) as f32;
            let y = (row * 9 + 4) as f32;
            let id = 10 + i * 2;
            if i % 4 == 0 {
                let tv = view(
                    Some(&container),
                    id,
                    ViewKind::Text,
                    rect(x, y, measured.width.0.min(26.0), measured.height.0.min(8.0)),
                );
                crate::text::set(
                    &tv,
                    &label_text,
                    &label_layout,
                    Bounds::new(Point::default(), measured),
                );
            } else {
                let cell = view(Some(&container), id, ViewKind::View, rect(x, y, 24.0, 7.0));
                cell.state_mut().style.background_color =
                    Color::rgba((50 + (i * 11) % 180) as u8, 120, 200, 255);
            }
        }

        // Initial whole frame at rest.
        let back = target(&gfx, size);
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        let _ = surface.take_damage();
        assert_eq!(motion_cache_bytes_for_test(), 0);

        // Start a 200 ms linear translateX: 0 -> 80 transition.
        start_translate_x_transition(&surface, &container, 0.0, 80.0, 200.0);

        // Frame 1 (t = 0 ms): captures all 200 children + container + root (202 draws).
        surface.step_frame_clients_at(1.000);
        let areas = changed_areas(&surface, size);
        DRAWN.with(|d| d.set(0));
        draw_into(&surface, &gfx, &back, 1.0, false, None, Some(&areas), None).unwrap();
        assert_eq!(DRAWN.with(std::cell::Cell::get), 202);
        assert!(motion_cache_bytes_for_test() > 0);

        // Frames 2..=9 (t = 20..180 ms): cache hit skips all 200 descendants (root only = 1).
        for step in 1..=9 {
            let now = 1.0 + f64::from(step) * 0.020;
            surface.step_frame_clients_at(now);
            let areas = changed_areas(&surface, size);
            DRAWN.with(|d| d.set(0));
            draw_into(&surface, &gfx, &back, 1.0, false, None, Some(&areas), None).unwrap();
            assert_eq!(
                DRAWN.with(std::cell::Cell::get),
                1,
                "frame {} should draw root only and blit cached subtree",
                step + 1
            );
            // Verify partial frame matches a fresh whole render byte-for-byte.
            let fresh = target(&gfx, size);
            draw_into(&surface, &gfx, &fresh, 1.0, false, None, None, None).unwrap();
            assert_same_pixels(&gfx, &back, &fresh, size, "mid-slide partial vs whole");
        }

        // Frame 10 (t = 200 ms): settles, drops cache, draws uncached with byte-for-byte parity.
        surface.step_frame_clients_at(1.200);
        assert_eq!(motion_cache_bytes_for_test(), 0);
        let areas = changed_areas(&surface, size);
        fill_with_damage_and_compare_whole(&surface, &gfx, &back, size, &areas);
        clear_motion_caches();
    }

    #[test]
    fn translating_subtree_preserves_cleartype_at_fractional_hidpi_and_ancestor_bg() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        let cleartype_enabled = cleartype_enabled_on_host();
        let (text, layout, measured) = make_text_fixture("ClearType HiDPI phase check", 14.0);
        let white = Color::rgba(255, 255, 255, 255);

        for scale in [1.0f32, 1.25, 1.5, 2.0] {
            for tier_self_bg in [true, false] {
                clear_motion_caches();
                let dip_w = 340.0f32;
                let dip_h = 160.0f32;
                let size = (
                    (dip_w * scale).round() as u32,
                    (dip_h * scale).round() as u32,
                );
                let surface = Surface::new(Default::default());
                surface.resized(size, scale);
                surface.root.state_mut().style.background_color = white;

                // Placed at y = 35.0 pt (52.5 px half-pixel phase at 1.5x).
                let pane = view(
                    Some(&surface.root),
                    2,
                    ViewKind::View,
                    rect(0.0, 35.0, 220.0, 90.0),
                );
                {
                    let mut s = pane.state_mut();
                    s.style.background_color = if tier_self_bg {
                        white
                    } else {
                        Color::TRANSPARENT
                    };
                    s.style.overflow_hidden = true;
                }
                let tv = view(
                    Some(&pane),
                    4,
                    ViewKind::Text,
                    rect(12.0, 16.0, measured.width.0, measured.height.0),
                );
                crate::text::set(&tv, &text, &layout, Bounds::new(Point::default(), measured));
                // Add 16 lightweight sibling boxes so the subtree meets the complexity gate.
                for i in 0..16u32 {
                    let b = view(
                        Some(&pane),
                        10 + i * 2,
                        ViewKind::View,
                        rect(
                            12.0 + (i % 8) as f32 * 22.0,
                            56.0 + (i / 8) as f32 * 12.0,
                            16.0,
                            8.0,
                        ),
                    );
                    b.state_mut().style.background_color = Color::rgba(230, 235, 245, 255);
                }

                // Target delta = 80 pt (whole pixels at 1.0, 1.25, 1.5, 2.0).
                start_translate_x_transition(&surface, &pane, 0.0, 80.0, 200.0);
                surface.step_frame_clients_at(1.000);

                // Frame 1 capture into opaque target.
                let cached_bmp = opaque_target_at(&gfx, size, scale);
                draw_into(&surface, &gfx, &cached_bmp, scale, false, None, None, None).unwrap();
                assert!(
                    motion_cache_bytes_for_test() > 0,
                    "scale {scale} tier_self_bg {tier_self_bg} must cache"
                );

                // Frame 2 mid-slide at t = 100 ms (translateX = 40.0 pt = whole pixels at all 4 scales).
                surface.step_frame_clients_at(1.100);
                DRAWN.with(|d| d.set(0));
                draw_into(&surface, &gfx, &cached_bmp, scale, false, None, None, None).unwrap();
                assert_eq!(
                    DRAWN.with(std::cell::Cell::get),
                    1,
                    "scale {scale} tier_self_bg {tier_self_bg} must hit cache"
                );

                // Compare cached mid-slide render against uncached (`offscreen = true`) render.
                let uncached_bmp = opaque_target_at(&gfx, size, scale);
                draw_into(&surface, &gfx, &uncached_bmp, scale, true, None, None, None).unwrap();

                let got = read_opaque(&gfx, &cached_bmp, size);
                let want = read_opaque(&gfx, &uncached_bmp, size);

                // Check interior text region for exact pixel parity and ClearType RGB fringes.
                let x0 = ((40.0 + 12.0) * scale).floor() as u32;
                let x1 = ((40.0 + 12.0 + measured.width.0) * scale)
                    .ceil()
                    .min(size.0 as f32) as u32;
                let y0 = ((35.0 + 16.0) * scale).floor() as u32;
                let y1 = ((35.0 + 16.0 + measured.height.0) * scale)
                    .ceil()
                    .min(size.1 as f32) as u32;
                let mut diffs = 0usize;
                let mut ink = 0usize;
                let mut fringe = 0usize;
                for y in y0..y1 {
                    for x in x0..x1 {
                        let idx = ((y * size.0 + x) * 4) as usize;
                        if got[idx..idx + 3] != want[idx..idx + 3] {
                            diffs += 1;
                        }
                        let b = &got[idx..idx + 3];
                        if b[0] < 245 || b[1] < 245 || b[2] < 245 {
                            ink += 1;
                            if (i32::from(b[0]) - i32::from(b[1])).abs() > 4
                                || (i32::from(b[1]) - i32::from(b[2])).abs() > 4
                            {
                                fringe += 1;
                            }
                        }
                    }
                }
                assert_eq!(
                    diffs, 0,
                    "scale {scale} tier_self_bg {tier_self_bg}: cached text differed from uncached"
                );
                assert!(ink > 0, "expected rendered text ink at scale {scale}");
                if cleartype_enabled {
                    assert!(
                        fringe > 0,
                        "scale {scale} tier_self_bg {tier_self_bg}: expected ClearType RGB fringe"
                    );
                }
                clear_motion_caches();
            }
        }
    }

    #[test]
    fn translating_translucent_text_subtree_does_not_degrade_cleartype() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        clear_motion_caches();
        let size = (320, 140);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        // Two-color split backdrop (earlier siblings behind the sliding transparent pane).
        let left_bg = view(
            Some(&surface.root),
            2,
            ViewKind::View,
            rect(0.0, 0.0, 160.0, 140.0),
        );
        left_bg.state_mut().style.background_color = Color::rgba(255, 255, 255, 255);
        let right_bg = view(
            Some(&surface.root),
            4,
            ViewKind::View,
            rect(160.0, 0.0, 160.0, 140.0),
        );
        right_bg.state_mut().style.background_color = Color::rgba(240, 244, 250, 255);

        let pane = view(
            Some(&surface.root),
            6,
            ViewKind::View,
            rect(20.0, 16.0, 220.0, 100.0),
        );
        pane.state_mut().style.background_color = Color::TRANSPARENT;

        let (text, layout, measured) = make_text_fixture("Split backdrop ClearType", 14.0);
        let tv = view(
            Some(&pane),
            8,
            ViewKind::Text,
            rect(10.0, 12.0, measured.width.0, measured.height.0),
        );
        crate::text::set(&tv, &text, &layout, Bounds::new(Point::default(), measured));
        for i in 0..16u32 {
            let b = view(
                Some(&pane),
                12 + i * 2,
                ViewKind::View,
                rect(
                    10.0 + (i % 8) as f32 * 20.0,
                    50.0 + (i / 8) as f32 * 14.0,
                    12.0,
                    8.0,
                ),
            );
            b.state_mut().style.background_color = Color::rgba(180, 190, 210, 255);
        }

        start_translate_x_transition(&surface, &pane, 0.0, 60.0, 200.0);
        surface.step_frame_clients_at(1.000);
        surface.step_frame_clients_at(1.100);

        let cached_attempt = opaque_target(&gfx, size);
        draw_into(
            &surface,
            &gfx,
            &cached_attempt,
            1.0,
            false,
            None,
            None,
            None,
        )
        .unwrap();
        // Must decline premultiplied caching to avoid ClearType -> grayscale degradation.
        assert_eq!(motion_cache_bytes_for_test(), 0);

        let direct = opaque_target(&gfx, size);
        draw_into(&surface, &gfx, &direct, 1.0, true, None, None, None).unwrap();
        let got = read_opaque(&gfx, &cached_attempt, size);
        let want = read_opaque(&gfx, &direct, size);
        assert_eq!(got, want);

        if cleartype_enabled_on_host() {
            let mut fringe = 0usize;
            for y in 24..56 {
                for x in 55..230 {
                    let i = ((y * size.0 + x) * 4) as usize;
                    let p = &got[i..i + 3];
                    if (i32::from(p[0]) - i32::from(p[1])).abs() > 4
                        || (i32::from(p[1]) - i32::from(p[2])).abs() > 4
                    {
                        fringe += 1;
                    }
                }
            }
            assert!(
                fringe > 0,
                "translucent text subtree must keep ClearType RGB subpixel rendering"
            );
        }
        clear_motion_caches();
    }

    #[test]
    fn mid_slide_child_restyle_and_unparent_never_leave_stale_pixels() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        clear_motion_caches();
        let size = (380, 220);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        surface.root.state_mut().style.background_color = Color::rgba(255, 255, 255, 255);

        // Hidden earlier sibling behind `pane`: revealed mid-slide to verify
        // Tier-3 ancestor ground re-validation never paints stale ground over it.
        let backdrop_sib = view(
            Some(&surface.root),
            1,
            ViewKind::View,
            rect(30.0, 30.0, 120.0, 80.0),
        );
        {
            let mut s = backdrop_sib.state_mut();
            s.style.background_color = Color::rgba(245, 190, 40, 255);
            s.style.hidden = true;
        }

        // Unclipped wrapper (Tier-3 root ground) with 100 children including an overflowing child.
        let pane = view(
            Some(&surface.root),
            2,
            ViewKind::View,
            rect(10.0, 10.0, 240.0, 160.0),
        );
        pane.state_mut().style.background_color = Color::TRANSPARENT;

        let mut children = Vec::new();
        for i in 0..100u32 {
            let col = i % 10;
            let row = i / 10;
            let c = view(
                Some(&pane),
                10 + i * 2,
                ViewKind::View,
                rect((col * 22 + 4) as f32, (row * 14 + 4) as f32, 18.0, 10.0),
            );
            c.state_mut().style.background_color = Color::rgba(60, 130, 210, 255);
            children.push(c);
        }
        // An overflowing child extending past `pane`'s bottom edge.
        let overflowing = view(
            Some(&pane),
            500,
            ViewKind::View,
            rect(20.0, 162.0, 80.0, 24.0),
        );
        overflowing.state_mut().style.background_color = Color::rgba(220, 40, 40, 255);

        let compare_opaque = |back: &ID2D1Bitmap1, areas: &[D2D_RECT_F], label: &str| {
            draw_into(&surface, &gfx, back, 1.0, false, None, Some(areas), None).unwrap();
            let whole = opaque_target(&gfx, size);
            draw_into(&surface, &gfx, &whole, 1.0, false, None, None, None).unwrap();
            assert_eq!(
                read_opaque(&gfx, back, size),
                read_opaque(&gfx, &whole, size),
                "{label}: partial vs whole"
            );
            let direct = opaque_target(&gfx, size);
            draw_into(&surface, &gfx, &direct, 1.0, true, None, None, None).unwrap();
            assert_eq!(
                read_opaque(&gfx, back, size),
                read_opaque(&gfx, &direct, size),
                "{label}: cached partial vs uncached direct"
            );
        };

        let back = opaque_target(&gfx, size);
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        let _ = surface.take_damage();

        start_translate_x_transition(&surface, &pane, 0.0, 80.0, 200.0);

        // Frame 1 (t = 0 ms): capture under Tier-3 opaque root ground.
        surface.step_frame_clients_at(1.000);
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "frame 1 capture");
        assert!(motion_cache_bytes_for_test() > 0);

        // Frame 2 (t = 25 ms): cache hit.
        surface.step_frame_clients_at(1.025);
        let areas = changed_areas(&surface, size);
        DRAWN.with(|d| d.set(0));
        compare_opaque(&back, &areas, "frame 2 hit");

        // Frame 3 (t = 50 ms): mutate child c1 background color mid-slide.
        surface.step_frame_clients_at(1.050);
        children[0].state_mut().style.background_color = Color::rgba(20, 200, 60, 255);
        children[0].changed();
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "frame 3 child restyle");

        // Frame 4 (t = 75 ms): hit refreshed cache.
        surface.step_frame_clients_at(1.075);
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "frame 4 refreshed hit");

        // Frame 5 (held stationary!): unparent the overflowing child WITHOUT advancing `pane`.
        overflowing.unparent();
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "frame 5 overflowing child unparent");

        // Frame 6 (t = 100 ms): reveal earlier sibling behind transparent `pane`
        // mid-slide; Tier-3 re-validation must invalidate the opaque white cache
        // so the revealed yellow sibling is never obscured by stale ground.
        surface.step_frame_clients_at(1.100);
        backdrop_sib.state_mut().style.hidden = false;
        backdrop_sib.changed();
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "frame 6 earlier sibling revealed");

        // Frames 7..=8: continue sliding through settle.
        for t in [1.150, 1.200] {
            surface.step_frame_clients_at(t);
            let areas = changed_areas(&surface, size);
            compare_opaque(&back, &areas, "post-reveal slide");
        }
        assert_eq!(motion_cache_bytes_for_test(), 0);
        clear_motion_caches();
    }

    #[test]
    fn continuous_child_animation_trips_thrash_guard_and_frees_vram() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        clear_motion_caches();
        let size = (360, 200);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        let pane = view(
            Some(&surface.root),
            2,
            ViewKind::View,
            rect(0.0, 0.0, 240.0, 160.0),
        );
        pane.state_mut().style.background_color = Color::rgba(255, 255, 255, 255);
        pane.state_mut().style.overflow_hidden = true;

        let canvas = view(
            Some(&pane),
            4,
            ViewKind::Canvas,
            rect(8.0, 8.0, 120.0, 60.0),
        );
        crate::canvas::create(&canvas);
        for i in 0..8u32 {
            let c = view(
                Some(&pane),
                10 + i * 2,
                ViewKind::View,
                rect(8.0 + i as f32 * 24.0, 80.0, 18.0, 18.0),
            );
            c.state_mut().style.background_color = Color::rgba(80, 120, 200, 255);
        }

        let back = target(&gfx, size);
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        let _ = surface.take_damage();

        start_translate_x_transition(&surface, &pane, 0.0, 80.0, 200.0);

        // Frame 1: initial capture allocates VRAM.
        surface.step_frame_clients_at(1.000);
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        assert!(motion_cache_bytes_for_test() > 0);
        assert!(!motion_cache_bypassed_for_test(surface.key(), pane.id()));

        // Frame 2: first mid-slide canvas invalidation (miss 1) re-captures.
        surface.step_frame_clients_at(1.020);
        canvas.changed_rect(rect(0.0, 0.0, 40.0, 20.0));
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        assert!(motion_cache_bytes_for_test() > 0);
        assert!(!motion_cache_bypassed_for_test(surface.key(), pane.id()));

        // Frame 3: second mid-slide canvas invalidation (miss 2) trips thrash guard and frees VRAM.
        surface.step_frame_clients_at(1.040);
        canvas.changed_rect(rect(10.0, 0.0, 40.0, 20.0));
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        assert_eq!(motion_cache_bytes_for_test(), 0);
        assert!(motion_cache_bypassed_for_test(surface.key(), pane.id()));

        // Frame 4: stays bypassed with 0 VRAM for the rest of the motion run.
        surface.step_frame_clients_at(1.060);
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        assert_eq!(motion_cache_bytes_for_test(), 0);
        assert!(motion_cache_bypassed_for_test(surface.key(), pane.id()));

        // Settle clears the bypass entry cleanly.
        surface.step_frame_clients_at(1.200);
        assert!(!motion_cache_bypassed_for_test(surface.key(), pane.id()));
        assert_eq!(motion_cache_bytes_for_test(), 0);
        clear_motion_caches();
    }

    #[test]
    fn motion_cache_frees_vram_on_settle_minimize_detach_and_trim() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        let size = (360, 200);
        let setup_sliding = || {
            clear_motion_caches();
            let surface = Surface::new(Default::default());
            surface.resized(size, 1.0);
            let pane = view(
                Some(&surface.root),
                2,
                ViewKind::View,
                rect(0.0, 0.0, 220.0, 150.0),
            );
            pane.state_mut().style.background_color = Color::rgba(255, 255, 255, 255);
            pane.state_mut().style.overflow_hidden = true;
            for i in 0..20u32 {
                let c = view(
                    Some(&pane),
                    10 + i * 2,
                    ViewKind::View,
                    rect((i % 5) as f32 * 30.0, (i / 5) as f32 * 30.0, 20.0, 20.0),
                );
                c.state_mut().style.background_color = Color::rgba(100, 140, 220, 255);
            }
            let back = target(&gfx, size);
            start_translate_x_transition(&surface, &pane, 0.0, 80.0, 200.0);
            surface.step_frame_clients_at(1.000);
            draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
            surface.step_frame_clients_at(1.040);
            draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
            assert!(motion_cache_bytes_for_test() > 0);
            (surface, pane)
        };

        // (a) Transition completion (`step.finished == true`).
        {
            let (surface, _pane) = setup_sliding();
            surface.step_frame_clients_at(1.200);
            assert_eq!(motion_cache_bytes_for_test(), 0);
        }

        // (b) `surface.release_surface()` (window minimize / hide).
        {
            let (surface, _pane) = setup_sliding();
            surface.release_surface();
            assert_eq!(motion_cache_bytes_for_test(), 0);
        }

        // (c) `view.unparent()` (view detach).
        {
            let (_surface, pane) = setup_sliding();
            pane.unparent();
            assert_eq!(motion_cache_bytes_for_test(), 0);
        }

        // (d) `gfx::trim()`.
        {
            let (_surface, _pane) = setup_sliding();
            gfx::trim();
            assert_eq!(motion_cache_bytes_for_test(), 0);
        }

        // (e) Ancestor `host.unparent()` while `pane` remains parented to `host`.
        {
            clear_motion_caches();
            let surface = Surface::new(Default::default());
            surface.resized(size, 1.0);
            let host = view(
                Some(&surface.root),
                1,
                ViewKind::View,
                rect(0.0, 0.0, 300.0, 180.0),
            );
            let pane = view(Some(&host), 2, ViewKind::View, rect(0.0, 0.0, 220.0, 150.0));
            pane.state_mut().style.background_color = Color::rgba(255, 255, 255, 255);
            pane.state_mut().style.overflow_hidden = true;
            for i in 0..20u32 {
                let c = view(
                    Some(&pane),
                    10 + i * 2,
                    ViewKind::View,
                    rect((i % 5) as f32 * 30.0, (i / 5) as f32 * 30.0, 20.0, 20.0),
                );
                c.state_mut().style.background_color = Color::rgba(100, 140, 220, 255);
            }
            let back = target(&gfx, size);
            start_translate_x_transition(&surface, &pane, 0.0, 80.0, 200.0);
            surface.step_frame_clients_at(1.000);
            draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
            surface.step_frame_clients_at(1.040);
            draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
            assert!(motion_cache_bytes_for_test() > 0);
            host.unparent();
            assert_eq!(motion_cache_bytes_for_test(), 0);
        }
    }

    #[test]
    fn mid_slide_focused_input_caret_blink_invalidates_motion_cache() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        clear_motion_caches();
        let size = (380, 220);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        surface.root.state_mut().style.background_color = Color::rgba(255, 255, 255, 255);

        let pane = view(
            Some(&surface.root),
            2,
            ViewKind::View,
            rect(10.0, 10.0, 240.0, 160.0),
        );
        pane.state_mut().style.background_color = Color::rgba(255, 255, 255, 255);
        pane.state_mut().style.overflow_hidden = true;
        for i in 0..20u32 {
            let c = view(
                Some(&pane),
                10 + i * 2,
                ViewKind::View,
                rect(
                    (i % 5) as f32 * 40.0 + 4.0,
                    56.0 + (i / 5) as f32 * 22.0,
                    30.0,
                    14.0,
                ),
            );
            c.state_mut().style.background_color = Color::rgba(80, 140, 220, 255);
        }

        // Focused windowless RichEdit input inside the sliding pane.
        let field = view(
            Some(&pane),
            500,
            ViewKind::Input,
            rect(10.0, 10.0, 180.0, 30.0),
        );
        crate::text_input::create(&surface, &field);
        let mut cfg = nsh_core::InputConfig::default();
        cfg.style.color = Color::rgba(20, 20, 20, 255);
        cfg.caret_color = Some(Color::rgba(220, 20, 20, 255));
        cfg.editable = true;
        cfg.caret_hidden = false;
        crate::text_input::config(&surface, &field, &cfg);
        crate::text_input::value(&field, "Hello", 1);
        crate::text_input::focus(&field);
        crate::text_input::window_focus_for(&surface, nsh_core::ROOT_ID, true);

        let compare_opaque = |back: &ID2D1Bitmap1, areas: &[D2D_RECT_F], label: &str| {
            draw_into(&surface, &gfx, back, 1.0, false, None, Some(areas), None).unwrap();
            let whole = opaque_target(&gfx, size);
            draw_into(&surface, &gfx, &whole, 1.0, false, None, None, None).unwrap();
            assert_eq!(
                read_opaque(&gfx, back, size),
                read_opaque(&gfx, &whole, size),
                "{label}: partial vs whole"
            );
            let direct = opaque_target(&gfx, size);
            draw_into(&surface, &gfx, &direct, 1.0, true, None, None, None).unwrap();
            assert_eq!(
                read_opaque(&gfx, back, size),
                read_opaque(&gfx, &direct, size),
                "{label}: cached partial vs uncached direct"
            );
        };

        // Initial draw so RichEdit lays out text and places its caret.
        let back = opaque_target(&gfx, size);
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        let _ = surface.take_damage();

        start_translate_x_transition(&surface, &pane, 0.0, 80.0, 200.0);

        // Frame 1 (t = 0 ms): capture with caret ON.
        surface.step_frame_clients_at(1.000);
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "caret frame 1 capture");
        assert!(motion_cache_bytes_for_test() > 0);

        // Frame 2 (t = 25 ms): cache hit with caret ON.
        surface.step_frame_clients_at(1.025);
        let areas = changed_areas(&surface, size);
        DRAWN.with(|d| d.set(0));
        compare_opaque(&back, &areas, "caret frame 2 hit");
        let before_blink = read_opaque(&gfx, &back, size);

        // Frame 3 (stationary mid-slide): blink caret OFF via production path.
        crate::text_input::blink_caret_for_test(&field);
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "caret frame 3 blink off");
        let after_blink_off = read_opaque(&gfx, &back, size);
        assert_ne!(
            before_blink, after_blink_off,
            "caret blink off must visibly update pixels (not freeze caret)"
        );

        // Frame 4 (t = 75 ms): hit refreshed cache with caret OFF.
        surface.step_frame_clients_at(1.075);
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "caret frame 4 hit caret off");

        // Frame 5 (stationary): second mid-slide blink (caret ON) trips THRASH_LIMIT
        // and frees VRAM while staying pixel-exact.
        crate::text_input::blink_caret_for_test(&field);
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "caret frame 5 blink on thrash");
        assert_eq!(motion_cache_bytes_for_test(), 0);

        // Settle and tear down focus cleanly.
        surface.step_frame_clients_at(1.200);
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "caret settle");
        assert_eq!(motion_cache_bytes_for_test(), 0);
        crate::text_input::removed(&surface, &pane);
        clear_motion_caches();
    }

    /// A field's `selectionColor` fills its selection as the other
    /// platforms draw it: `#2563eb33` is 20% of that blue over the white
    /// behind the field (`#d3e0fb`), not the blue made opaque.
    #[test]
    fn an_input_selection_is_its_color_over_the_backdrop() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        let size = (240, 60);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        surface.root.state_mut().style.background_color = Color::rgba(255, 255, 255, 255);
        let field = view(
            Some(&surface.root),
            2,
            ViewKind::Input,
            rect(10.0, 10.0, 200.0, 30.0),
        );
        crate::text_input::create(&surface, &field);
        let mut cfg = nsh_core::InputConfig::default();
        cfg.style.color = Color::rgba(20, 20, 20, 255);
        cfg.selection_color = Some(Color(0x2563_eb33));
        cfg.editable = true;
        crate::text_input::config(&surface, &field, &cfg);
        crate::text_input::value(&field, "WWWWWWWW", 1);
        crate::text_input::focus(&field);
        crate::text_input::window_focus(&surface, true);
        crate::text_input::set_selection(&field, 0, 8);
        let back = opaque_target(&gfx, size);
        // The first pass lays the text out.
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        let pixels = read_opaque(&gfx, &back, size);
        let count = |[r, g, b]: [u8; 3]| {
            pixels
                .chunks(4)
                .filter(|p| p[2].abs_diff(r) <= 2 && p[1].abs_diff(g) <= 2 && p[0].abs_diff(b) <= 2)
                .count()
        };
        let highlight = count([0xd3, 0xe0, 0xfb]);
        assert!(
            highlight > 100,
            "the selection's 20% blue: {highlight} pixels"
        );
        assert_eq!(count([0x25, 0x63, 0xeb]), 0, "the blue made opaque");
        crate::text_input::removed(&surface, &field);
    }

    #[test]
    fn mid_slide_child_spinner_keyframes_invalidates_and_trips_thrash_guard() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        clear_motion_caches();
        let size = (380, 220);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        surface.root.state_mut().style.background_color = Color::rgba(255, 255, 255, 255);

        let pane = view(
            Some(&surface.root),
            2,
            ViewKind::View,
            rect(10.0, 10.0, 240.0, 160.0),
        );
        pane.state_mut().style.background_color = Color::rgba(255, 255, 255, 255);
        pane.state_mut().style.overflow_hidden = true;
        for i in 0..20u32 {
            let c = view(
                Some(&pane),
                10 + i * 2,
                ViewKind::View,
                rect(
                    (i % 5) as f32 * 40.0 + 4.0,
                    64.0 + (i / 5) as f32 * 22.0,
                    30.0,
                    14.0,
                ),
            );
            c.state_mut().style.background_color = Color::rgba(70, 130, 210, 255);
        }

        // Child view running an infinite `Spin` keyframe animation inside `pane`.
        let spinner = view(
            Some(&pane),
            500,
            ViewKind::View,
            rect(20.0, 18.0, 44.0, 12.0),
        );
        {
            let old = spinner.state().style.clone();
            {
                let mut s = spinner.state_mut();
                s.style.background_color = Color::rgba(220, 40, 40, 255);
                s.style.animation = Some(nsh_core::KeyframeAnimation {
                    keyframes: nsh_core::Keyframes::Spin,
                    duration: 400.0,
                    delay: 0.0,
                    easing: [0.0, 0.0, 1.0, 1.0],
                    iterations: None,
                    frame_rate: None,
                });
            }
            crate::transition::style_changed(&surface, &spinner, &old);
        }

        let compare_opaque = |back: &ID2D1Bitmap1, areas: &[D2D_RECT_F], label: &str| {
            draw_into(&surface, &gfx, back, 1.0, false, None, Some(areas), None).unwrap();
            let whole = opaque_target(&gfx, size);
            draw_into(&surface, &gfx, &whole, 1.0, false, None, None, None).unwrap();
            assert_eq!(
                read_opaque(&gfx, back, size),
                read_opaque(&gfx, &whole, size),
                "{label}: partial vs whole"
            );
            let direct = opaque_target(&gfx, size);
            draw_into(&surface, &gfx, &direct, 1.0, true, None, None, None).unwrap();
            assert_eq!(
                read_opaque(&gfx, back, size),
                read_opaque(&gfx, &direct, size),
                "{label}: cached partial vs uncached direct"
            );
        };

        let back = opaque_target(&gfx, size);
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        let _ = surface.take_damage();

        start_translate_x_transition(&surface, &pane, 0.0, 80.0, 200.0);

        // Frame 1 (t = 0 ms): initial capture.
        surface.step_frame_clients_at(1.000);
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "spinner frame 1 capture");
        assert!(motion_cache_bytes_for_test() > 0);
        let frame1_pixels = read_opaque(&gfx, &back, size);

        // Frame 2 (t = 50 ms): spinner rotates (miss #1 -> refresh).
        surface.step_frame_clients_at(1.050);
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "spinner frame 2 miss 1");
        assert_ne!(
            frame1_pixels,
            read_opaque(&gfx, &back, size),
            "spinner must keep rotating mid-slide"
        );

        // Frame 3 (t = 100 ms): spinner rotates again (miss #2 -> THRASH_LIMIT frees VRAM).
        surface.step_frame_clients_at(1.100);
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "spinner frame 3 thrash bypass");
        assert_eq!(motion_cache_bytes_for_test(), 0);

        // Frames 4..=5 (through settle): direct rendering stays pixel-exact and VRAM stays 0.
        for t in [1.150, 1.200] {
            surface.step_frame_clients_at(t);
            let areas = changed_areas(&surface, size);
            compare_opaque(&back, &areas, "spinner post-thrash");
            assert_eq!(motion_cache_bytes_for_test(), 0);
        }
        clear_motion_caches();
    }

    #[test]
    fn mid_slide_async_image_decode_invalidates_motion_cache() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        clear_motion_caches();
        let size = (380, 220);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        surface.root.state_mut().style.background_color = Color::rgba(255, 255, 255, 255);

        let pane = view(
            Some(&surface.root),
            2,
            ViewKind::View,
            rect(10.0, 10.0, 240.0, 160.0),
        );
        pane.state_mut().style.background_color = Color::rgba(255, 255, 255, 255);
        pane.state_mut().style.overflow_hidden = true;
        for i in 0..20u32 {
            let c = view(
                Some(&pane),
                10 + i * 2,
                ViewKind::View,
                rect(
                    (i % 5) as f32 * 40.0 + 4.0,
                    68.0 + (i / 5) as f32 * 22.0,
                    30.0,
                    14.0,
                ),
            );
            c.state_mut().style.background_color = Color::rgba(70, 130, 210, 255);
        }

        // Image view starts unloaded (no decoded picture yet).
        let img = view(
            Some(&pane),
            500,
            ViewKind::Image,
            rect(16.0, 12.0, 48.0, 48.0),
        );
        crate::image::create(&img);

        let compare_opaque = |back: &ID2D1Bitmap1, areas: &[D2D_RECT_F], label: &str| {
            draw_into(&surface, &gfx, back, 1.0, false, None, Some(areas), None).unwrap();
            let whole = opaque_target(&gfx, size);
            draw_into(&surface, &gfx, &whole, 1.0, false, None, None, None).unwrap();
            assert_eq!(
                read_opaque(&gfx, back, size),
                read_opaque(&gfx, &whole, size),
                "{label}: partial vs whole"
            );
            let direct = opaque_target(&gfx, size);
            draw_into(&surface, &gfx, &direct, 1.0, true, None, None, None).unwrap();
            assert_eq!(
                read_opaque(&gfx, back, size),
                read_opaque(&gfx, &direct, size),
                "{label}: cached partial vs uncached direct"
            );
        };

        let back = opaque_target(&gfx, size);
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        let _ = surface.take_damage();

        start_translate_x_transition(&surface, &pane, 0.0, 80.0, 200.0);

        // Frame 1 (t = 0 ms): capture while image is still blank/loading.
        surface.step_frame_clients_at(1.000);
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "image frame 1 capture");
        assert!(motion_cache_bytes_for_test() > 0);

        // Frame 2 (t = 25 ms): cache hit while image is still loading.
        surface.step_frame_clients_at(1.025);
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "image frame 2 hit");
        let before_decode = read_opaque(&gfx, &back, size);

        // Frame 3 (stationary mid-slide): async image decode completes via `image::loaded`.
        crate::image::finish_load_for_test(&surface, &img, 48, 48.0, [40, 190, 30, 255]);
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "image frame 3 async decode arrival");
        let after_decode = read_opaque(&gfx, &back, size);
        assert_ne!(
            before_decode, after_decode,
            "async image decode completion must appear immediately (not stay blank)"
        );

        // Frame 4 (t = 75 ms): hit refreshed cache with decoded image baked in.
        surface.step_frame_clients_at(1.075);
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "image frame 4 refreshed hit");
        assert!(motion_cache_bytes_for_test() > 0);

        // Frame 5 (t = 200 ms): settle frees VRAM.
        surface.step_frame_clients_at(1.200);
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "image frame 5 settle");
        assert_eq!(motion_cache_bytes_for_test(), 0);
        clear_motion_caches();
    }

    #[test]
    fn mid_slide_inner_scroll_invalidates_motion_cache() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        clear_motion_caches();
        let size = (380, 220);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        surface.root.state_mut().style.background_color = Color::rgba(255, 255, 255, 255);

        let pane = view(
            Some(&surface.root),
            2,
            ViewKind::View,
            rect(10.0, 10.0, 240.0, 160.0),
        );
        pane.state_mut().style.background_color = Color::rgba(255, 255, 255, 255);
        pane.state_mut().style.overflow_hidden = true;
        for i in 0..20u32 {
            let c = view(
                Some(&pane),
                10 + i * 2,
                ViewKind::View,
                rect(
                    (i % 5) as f32 * 40.0 + 4.0,
                    92.0 + (i / 5) as f32 * 16.0,
                    30.0,
                    12.0,
                ),
            );
            c.state_mut().style.background_color = Color::rgba(70, 130, 210, 255);
        }

        // Scrollable child inside `pane` with two distinct vertical bands.
        let scroller = view(
            Some(&pane),
            500,
            ViewKind::Scroll,
            rect(12.0, 8.0, 180.0, 76.0),
        );
        scroller.state_mut().style.background_color = Color::rgba(245, 245, 245, 255);
        crate::scroll::config(&surface, &scroller, false, false, false, false);
        crate::scroll::content(
            &surface,
            &scroller,
            nsh_core::Size::new(Points(180.0), Points(260.0)),
        );
        let top_band = view(
            Some(&scroller),
            502,
            ViewKind::View,
            rect(8.0, 4.0, 140.0, 60.0),
        );
        top_band.state_mut().style.background_color = Color::rgba(40, 110, 220, 255);
        let bottom_band = view(
            Some(&scroller),
            504,
            ViewKind::View,
            rect(8.0, 84.0, 140.0, 60.0),
        );
        bottom_band.state_mut().style.background_color = Color::rgba(220, 45, 65, 255);

        let compare_opaque = |back: &ID2D1Bitmap1, areas: &[D2D_RECT_F], label: &str| {
            draw_into(&surface, &gfx, back, 1.0, false, None, Some(areas), None).unwrap();
            let whole = opaque_target(&gfx, size);
            draw_into(&surface, &gfx, &whole, 1.0, false, None, None, None).unwrap();
            assert_eq!(
                read_opaque(&gfx, back, size),
                read_opaque(&gfx, &whole, size),
                "{label}: partial vs whole"
            );
            let direct = opaque_target(&gfx, size);
            draw_into(&surface, &gfx, &direct, 1.0, true, None, None, None).unwrap();
            assert_eq!(
                read_opaque(&gfx, back, size),
                read_opaque(&gfx, &direct, size),
                "{label}: cached partial vs uncached direct"
            );
        };

        let back = opaque_target(&gfx, size);
        draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        let _ = surface.take_damage();

        start_translate_x_transition(&surface, &pane, 0.0, 80.0, 200.0);

        // Frame 1 (t = 0 ms): capture with scroll offset y = 0 (blue top band visible).
        surface.step_frame_clients_at(1.000);
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "scroll frame 1 capture");
        assert!(motion_cache_bytes_for_test() > 0);

        // Frame 2 (t = 25 ms): cache hit at scroll offset y = 0.
        surface.step_frame_clients_at(1.025);
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "scroll frame 2 hit");
        let before_scroll = read_opaque(&gfx, &back, size);

        // Frame 3 (stationary mid-slide): scroll inner `<Scroll>` down by 80 pt.
        crate::scroll::scroll_by(&surface, &scroller, 0.0, 80.0);
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "scroll frame 3 inner scroll_by");
        let after_scroll = read_opaque(&gfx, &back, size);
        assert_ne!(
            before_scroll, after_scroll,
            "inner scroll mid-slide must immediately paint newly scrolled content"
        );

        // Frame 4 (t = 75 ms): hit refreshed cache at scroll offset y = 80.
        surface.step_frame_clients_at(1.075);
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "scroll frame 4 refreshed hit");
        assert!(motion_cache_bytes_for_test() > 0);

        // Frame 5 (t = 200 ms): settle frees VRAM.
        surface.step_frame_clients_at(1.200);
        let areas = changed_areas(&surface, size);
        compare_opaque(&back, &areas, "scroll frame 5 settle");
        assert_eq!(motion_cache_bytes_for_test(), 0);
        clear_motion_caches();
    }

    #[test]
    fn text_shadow_expands_overflow_own_area_and_drawn_area() {
        use nsh_core::{AttributedText, ResolvedTextStyle, TextEngine, TextShadow, TextSpan};

        let engine = crate::text::DWriteTextEngine::new(crate::text::ui_family());
        let label = "Shadow";
        let make_text = |shadow: Option<TextShadow>, overflow_hidden: bool| {
            let style = ResolvedTextStyle {
                font_size: Points(20.0),
                color: Color::BLACK,
                ..Default::default()
            };
            let text = std::sync::Arc::new(AttributedText {
                text: label.into(),
                spans: vec![TextSpan {
                    start: 0,
                    end: label.encode_utf16().count() as u32,
                    style,
                }],
                shadow,
                ..Default::default()
            });
            let prepared = engine.prepare(&text);
            let measured = engine.measure(&prepared, None);
            let layout = engine.layout(&prepared, measured);
            let tv = view(
                None,
                2,
                ViewKind::Text,
                rect(0.0, 0.0, measured.width.0, measured.height.0),
            );
            tv.state_mut().style.overflow_hidden = overflow_hidden;
            crate::text::set(&tv, &text, &layout, Bounds::new(Point::default(), measured));
            (tv, measured.width.0, measured.height.0)
        };

        let (plain, w, h) = make_text(None, false);
        assert_eq!(
            crate::text::paint_overflow(&plain.state()),
            crate::text::TextOverflow::default()
        );
        let own = own_area(&plain.state());
        assert_eq!(
            (own.left, own.top, own.right, own.bottom),
            (-1.0, -1.0, w + 1.0, h + 1.0)
        );
        assert_eq!(area(&plain), (-1.0, -1.0, w + 1.0, h + 1.0));

        // Transparent shadows paint nothing and add no overflow.
        let (transparent, _, _) = make_text(
            Some(TextShadow {
                color: Color::TRANSPARENT,
                offset_x: Points(10.0),
                offset_y: Points(10.0),
                radius: Points(8.0),
            }),
            false,
        );
        assert_eq!(
            crate::text::paint_overflow(&transparent.state()),
            crate::text::TextOverflow::default()
        );

        // Unblurred shadow with positive offsets expands right and bottom only.
        let (pos, w, h) = make_text(
            Some(TextShadow {
                color: Color::BLACK,
                offset_x: Points(8.0),
                offset_y: Points(6.0),
                radius: Points::ZERO,
            }),
            false,
        );
        let over = crate::text::paint_overflow(&pos.state());
        assert_eq!(over.left, 0.0);
        assert_eq!(over.top, 0.0);
        assert!(over.right >= 8.0, "right={}", over.right);
        assert!(over.bottom >= 6.0, "bottom={}", over.bottom);
        let own = own_area(&pos.state());
        assert_eq!(
            (own.left, own.top, own.right, own.bottom),
            (-1.0, -1.0, w + 1.0 + over.right, h + 1.0 + over.bottom)
        );
        assert_eq!(
            area(&pos),
            (-1.0, -1.0, w + 1.0 + over.right, h + 1.0 + over.bottom)
        );

        // Unblurred shadow with negative offsets expands left and top only.
        let (neg, w, h) = make_text(
            Some(TextShadow {
                color: Color::BLACK,
                offset_x: Points(-7.0),
                offset_y: Points(-5.0),
                radius: Points::ZERO,
            }),
            false,
        );
        let over = crate::text::paint_overflow(&neg.state());
        assert!(over.left >= 7.0, "left={}", over.left);
        assert!(over.top >= 5.0, "top={}", over.top);
        assert_eq!(over.right, 0.0);
        assert_eq!(over.bottom, 0.0);
        let own = own_area(&neg.state());
        assert_eq!(
            (own.left, own.top, own.right, own.bottom),
            (-1.0 - over.left, -1.0 - over.top, w + 1.0, h + 1.0)
        );
        assert_eq!(
            area(&neg),
            (-1.0 - over.left, -1.0 - over.top, w + 1.0, h + 1.0)
        );

        // Blurred shadow with mixed offsets expands all four sides (`3 * sigma = 12`).
        let blurred_spec = TextShadow {
            color: Color::BLACK,
            offset_x: Points(4.0),
            offset_y: Points(-2.0),
            radius: Points(8.0),
        };
        let (blurred, w, h) = make_text(Some(blurred_spec), false);
        let over = crate::text::paint_overflow(&blurred.state());
        assert!(over.left >= 8.0, "left={}", over.left);
        assert!(over.top >= 14.0, "top={}", over.top);
        assert!(over.right >= 16.0, "right={}", over.right);
        assert!(over.bottom >= 10.0, "bottom={}", over.bottom);
        let own = own_area(&blurred.state());
        assert_eq!(
            (own.left, own.top, own.right, own.bottom),
            (
                -1.0 - over.left,
                -1.0 - over.top,
                w + 1.0 + over.right,
                h + 1.0 + over.bottom,
            )
        );
        assert_eq!(
            area(&blurred),
            (
                -1.0 - over.left,
                -1.0 - over.top,
                w + 1.0 + over.right,
                h + 1.0 + over.bottom,
            )
        );

        // An unclipped parent's `drawn_area` includes its child's text shadow.
        let parent = view(None, 1, ViewKind::View, rect(0.0, 0.0, 20.0, 20.0));
        blurred.state_mut().frame = rect(20.0, 30.0, w, h);
        blurred.insert_before(&parent, None);
        let p_area = area(&parent);
        assert!(p_area.0 <= 20.0 - 1.0 - over.left);
        assert!(p_area.1 <= 30.0 - 1.0 - over.top);
        assert!(p_area.2 >= 20.0 + w + 1.0 + over.right);
        assert!(p_area.3 >= 30.0 + h + 1.0 + over.bottom);

        // `overflow: hidden` keeps `own_area` and `drawn_area` within the frame.
        let (clipped, w, h) = make_text(Some(blurred_spec), true);
        let own = own_area(&clipped.state());
        assert_eq!(
            (own.left, own.top, own.right, own.bottom),
            (-1.0, -1.0, w + 1.0, h + 1.0)
        );
        assert_eq!(area(&clipped), (-1.0, -1.0, w + 1.0, h + 1.0));
    }

    #[test]
    fn double_and_wavy_underlines_expand_overflow_past_solid() {
        use nsh_core::{
            AttributedText, DecorationStyle, ResolvedTextStyle, TextDecoration, TextEngine,
            TextSpan,
        };

        let engine = crate::text::DWriteTextEngine::new(crate::text::ui_family());
        let label = "Underline";
        let make_underlined =
            |deco_style: DecorationStyle, thickness: Option<Points>, offset: Option<Points>| {
                let style = ResolvedTextStyle {
                    font_size: Points(16.0),
                    color: Color::BLACK,
                    decoration: TextDecoration {
                        underline: true,
                        line_through: false,
                    },
                    decoration_style: deco_style,
                    decoration_thickness: thickness,
                    underline_offset: offset,
                    ..Default::default()
                };
                let text = std::sync::Arc::new(AttributedText {
                    text: label.into(),
                    spans: vec![TextSpan {
                        start: 0,
                        end: label.encode_utf16().count() as u32,
                        style,
                    }],
                    ..Default::default()
                });
                let prepared = engine.prepare(&text);
                let measured = engine.measure(&prepared, None);
                let layout = engine.layout(&prepared, measured);
                let tv = view(
                    None,
                    2,
                    ViewKind::Text,
                    rect(0.0, 0.0, measured.width.0, measured.height.0),
                );
                crate::text::set(&tv, &text, &layout, Bounds::new(Point::default(), measured));
                let over = crate::text::paint_overflow(&tv.state());
                (tv, over)
            };

        for (thickness, offset) in [(None, None), (Some(Points(3.0)), Some(Points(4.0)))] {
            let (solid, solid_over) = make_underlined(DecorationStyle::Solid, thickness, offset);
            let (double, double_over) = make_underlined(DecorationStyle::Double, thickness, offset);
            let (wavy, wavy_over) = make_underlined(DecorationStyle::Wavy, thickness, offset);

            assert!(solid_over.bottom > 0.0);
            assert!(
                double_over.bottom > solid_over.bottom,
                "double {} <= solid {}",
                double_over.bottom,
                solid_over.bottom
            );
            assert!(
                wavy_over.bottom > double_over.bottom,
                "wavy {} <= double {}",
                wavy_over.bottom,
                double_over.bottom
            );
            assert!(own_area(&double.state()).bottom > own_area(&solid.state()).bottom);
            assert!(own_area(&wavy.state()).bottom > own_area(&double.state()).bottom);
            assert!(area(&double).3 > area(&solid).3);
            assert!(area(&wavy).3 > area(&double).3);
        }

        // A negative `underlineOffset` reaching above the top edge expands `top`.
        let (above, above_over) = make_underlined(
            DecorationStyle::Wavy,
            Some(Points(2.0)),
            Some(Points(-24.0)),
        );
        assert!(above_over.top > 0.0, "top={}", above_over.top);
        assert!(own_area(&above.state()).top < -1.0);
        assert!(area(&above).1 < -1.0);
    }

    #[test]
    fn text_shadow_paints_outside_frame_unless_overflow_hidden() {
        use nsh_core::{AttributedText, ResolvedTextStyle, TextEngine, TextShadow, TextSpan};

        let Ok(gfx) = gfx::get() else {
            return;
        };
        let size = (240u32, 140u32);
        let engine = crate::text::DWriteTextEngine::new(crate::text::ui_family());
        let label = "Shadow";
        let white = Color::rgba(255, 255, 255, 255);
        let red = Color::rgba(255, 0, 0, 255);
        let is_red = |px: &[u8], x: u32, y: u32| {
            let i = ((y * size.0 + x) * 4) as usize;
            let (b, g, r) = (i32::from(px[i]), i32::from(px[i + 1]), i32::from(px[i + 2]));
            r - g > 15 && r - b > 15
        };

        let render_case = |shadow: TextShadow, overflow_hidden: bool| {
            let style = ResolvedTextStyle {
                font_size: Points(20.0),
                color: Color::BLACK,
                ..Default::default()
            };
            let text = std::sync::Arc::new(AttributedText {
                text: label.into(),
                spans: vec![TextSpan {
                    start: 0,
                    end: label.encode_utf16().count() as u32,
                    style,
                }],
                shadow: Some(shadow),
                ..Default::default()
            });
            let prepared = engine.prepare(&text);
            let measured = engine.measure(&prepared, None);
            let layout = engine.layout(&prepared, measured);
            let fx0 = 40u32;
            let fy0 = 40u32;
            let fw = measured.width.0.ceil() as u32;
            let fh = measured.height.0.ceil() as u32;

            let surface = Surface::new(Default::default());
            surface.resized(size, 1.0);
            surface.root.state_mut().style.background_color = white;
            let tv = view(
                Some(&surface.root),
                2,
                ViewKind::Text,
                rect(fx0 as f32, fy0 as f32, fw as f32, fh as f32),
            );
            tv.state_mut().style.overflow_hidden = overflow_hidden;
            crate::text::set(&tv, &text, &layout, Bounds::new(Point::default(), measured));
            let into = opaque_target(&gfx, size);
            draw_into(&surface, &gfx, &into, 1.0, false, None, None, None).unwrap();
            (
                read_opaque(&gfx, &into, size),
                (fx0, fy0, fx0 + fw, fy0 + fh),
            )
        };

        // Unblurred shadow shifted right and down paints outside right/bottom.
        let pos_shadow = TextShadow {
            color: red,
            offset_x: Points(12.0),
            offset_y: Points(10.0),
            radius: Points::ZERO,
        };
        let (px, (fx0, fy0, fx1, fy1)) = render_case(pos_shadow, false);
        let right_red = (fy0..size.1)
            .flat_map(|y| (fx1 + 2..size.0).map(move |x| (x, y)))
            .any(|(x, y)| is_red(&px, x, y));
        let bottom_red = (fy1 + 2..size.1)
            .flat_map(|y| (fx0..size.0).map(move |x| (x, y)))
            .any(|(x, y)| is_red(&px, x, y));
        assert!(right_red, "expected unblurred text shadow right of frame");
        assert!(bottom_red, "expected unblurred text shadow below frame");

        let (px_clipped, (fx0, fy0, fx1, fy1)) = render_case(pos_shadow, true);
        let outside_red = (0..size.1)
            .flat_map(|y| (0..size.0).map(move |x| (x, y)))
            .any(|(x, y)| {
                (x < fx0 || x >= fx1 || y < fy0 || y >= fy1) && is_red(&px_clipped, x, y)
            });
        assert!(
            !outside_red,
            "overflow: hidden must clip unblurred text shadow"
        );

        // Blurred shadow shifted left and up paints outside left/top.
        let neg_blurred = TextShadow {
            color: red,
            offset_x: Points(-10.0),
            offset_y: Points(-8.0),
            radius: Points(8.0),
        };
        let (px, (fx0, fy0, fx1, fy1)) = render_case(neg_blurred, false);
        let left_red = (0..fy1)
            .flat_map(|y| (0..fx0 - 2).map(move |x| (x, y)))
            .any(|(x, y)| is_red(&px, x, y));
        let top_red = (0..fy0 - 2)
            .flat_map(|y| (0..fx1).map(move |x| (x, y)))
            .any(|(x, y)| is_red(&px, x, y));
        assert!(left_red, "expected blurred text shadow left of frame");
        assert!(top_red, "expected blurred text shadow above frame");

        let (px_clipped, (fx0, fy0, fx1, fy1)) = render_case(neg_blurred, true);
        let outside_red = (0..size.1)
            .flat_map(|y| (0..size.0).map(move |x| (x, y)))
            .any(|(x, y)| {
                (x < fx0 || x >= fx1 || y < fy0 || y >= fy1) && is_red(&px_clipped, x, y)
            });
        assert!(
            !outside_red,
            "overflow: hidden must clip blurred text shadow"
        );
    }

    #[test]
    fn wavy_and_double_underline_paint_below_frame_unless_overflow_hidden() {
        use nsh_core::{
            AttributedText, DecorationStyle, ResolvedTextStyle, TextDecoration, TextEngine,
            TextSpan,
        };

        let Ok(gfx) = gfx::get() else {
            return;
        };
        let size = (220u32, 120u32);
        let engine = crate::text::DWriteTextEngine::new(crate::text::ui_family());
        let label = "Underline";
        let white = Color::rgba(255, 255, 255, 255);
        let red = Color::rgba(255, 0, 0, 255);
        let is_red = |px: &[u8], x: u32, y: u32| {
            let i = ((y * size.0 + x) * 4) as usize;
            let (b, g, r) = (i32::from(px[i]), i32::from(px[i + 1]), i32::from(px[i + 2]));
            r - g > 15 && r - b > 15
        };

        let render_underline = |deco_style: DecorationStyle, overflow_hidden: bool| {
            let style = ResolvedTextStyle {
                font_size: Points(16.0),
                line_height: Points(16.0),
                color: Color::BLACK,
                decoration: TextDecoration {
                    underline: true,
                    line_through: false,
                },
                decoration_color: Some(red),
                decoration_style: deco_style,
                decoration_thickness: Some(Points(4.0)),
                underline_offset: Some(Points(4.0)),
                ..Default::default()
            };
            let text = std::sync::Arc::new(AttributedText {
                text: label.into(),
                spans: vec![TextSpan {
                    start: 0,
                    end: label.encode_utf16().count() as u32,
                    style,
                }],
                ..Default::default()
            });
            let prepared = engine.prepare(&text);
            let measured = engine.measure(&prepared, None);
            let layout = engine.layout(&prepared, measured);
            let fx0 = 24u32;
            let fy0 = 32u32;
            let fw = measured.width.0.ceil() as u32;
            let fh = measured.height.0.ceil() as u32;

            let surface = Surface::new(Default::default());
            surface.resized(size, 1.0);
            surface.root.state_mut().style.background_color = white;
            let tv = view(
                Some(&surface.root),
                2,
                ViewKind::Text,
                rect(fx0 as f32, fy0 as f32, fw as f32, fh as f32),
            );
            tv.state_mut().style.overflow_hidden = overflow_hidden;
            crate::text::set(&tv, &text, &layout, Bounds::new(Point::default(), measured));
            let into = opaque_target(&gfx, size);
            draw_into(&surface, &gfx, &into, 1.0, false, None, None, None).unwrap();
            let px = read_opaque(&gfx, &into, size);
            let max_red_y = (0..size.1)
                .rev()
                .find(|&y| (0..size.0).any(|x| is_red(&px, x, y)));
            (max_red_y, fy0 + fh)
        };

        let (solid_max, fy1) = render_underline(DecorationStyle::Solid, false);
        let (double_max, _) = render_underline(DecorationStyle::Double, false);
        let (wavy_max, _) = render_underline(DecorationStyle::Wavy, false);

        let solid_y = solid_max.expect("solid underline should draw");
        let double_y = double_max.expect("double underline should draw");
        let wavy_y = wavy_max.expect("wavy underline should draw");
        assert!(solid_y >= fy1, "solid_y={solid_y} < fy1={fy1}");
        assert!(
            double_y > solid_y + 2,
            "double underline clipped: double_y={double_y}, solid_y={solid_y}"
        );
        assert!(
            wavy_y > solid_y + 4,
            "wavy underline clipped: wavy_y={wavy_y}, solid_y={solid_y}"
        );

        for deco_style in [DecorationStyle::Double, DecorationStyle::Wavy] {
            let (clipped_max, fy1) = render_underline(deco_style, true);
            assert!(
                clipped_max.is_none_or(|y| y < fy1),
                "{deco_style:?} escaped overflow: hidden: max_y={clipped_max:?}, fy1={fy1}"
            );
        }
    }

    /// `backgroundClip: "text"` paints the background inside the glyphs and
    /// under the text's own color, never in the box around them.
    #[test]
    fn background_clip_text_is_painted_in_the_glyphs_under_their_color() {
        use nsh_core::{AttributedText, ResolvedTextStyle, StyleValue, TextEngine, TextSpan};
        let Ok(gfx) = gfx::get() else {
            return;
        };
        let size = (140, 80);
        let engine = crate::text::DWriteTextEngine::new(crate::text::ui_family());
        // The pixels as BGR, in a box with room around the text.
        let render = |color: Color| -> Vec<[u8; 3]> {
            let text = std::sync::Arc::new(AttributedText {
                text: "MW".into(),
                spans: vec![TextSpan {
                    start: 0,
                    end: 2,
                    style: ResolvedTextStyle {
                        font_size: Points(40.0),
                        color,
                        ..Default::default()
                    },
                }],
                ..Default::default()
            });
            let prepared = engine.prepare(&text);
            let measured = engine.measure(&prepared, None);
            let layout = engine.layout(&prepared, measured);
            let surface = Surface::new(Default::default());
            surface.resized(size, 1.0);
            surface.root.state_mut().style.background_color = Color::rgba(255, 255, 255, 255);
            let tv = view(
                Some(&surface.root),
                2,
                ViewKind::Text,
                rect(0.0, 0.0, size.0 as f32, size.1 as f32),
            );
            let mut style = nsh_core::Style::default();
            for (key, value) in [
                ("backgroundImage", "linear-gradient(#00ff00, #00ff00)"),
                ("backgroundClip", "text"),
            ] {
                style.set(key, StyleValue::Str(value)).unwrap();
            }
            *tv.state_mut().style = style.view;
            let content = Bounds::new(Point::new(Points(10.0), Points(10.0)), measured);
            crate::text::set(&tv, &text, &layout, content);
            let into = opaque_target(&gfx, size);
            draw_into(&surface, &gfx, &into, 1.0, false, None, None, None).unwrap();
            read_opaque(&gfx, &into, size)
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| [p[0], p[1], p[2]])
                .collect()
        };
        let count =
            |pixels: &[[u8; 3]], color: [u8; 3]| pixels.iter().filter(|p| **p == color).count();
        let (white, green, red) = ([255, 255, 255], [0, 255, 0], [0, 0, 255]);

        let transparent = render(Color::TRANSPARENT);
        assert_eq!(transparent[0], white, "the box's corner is painted");
        assert!(count(&transparent, green) > 50, "no gradient in the glyphs");
        assert!(count(&transparent, white) > transparent.len() / 2);

        let opaque = render(Color::rgba(255, 0, 0, 255));
        assert!(count(&opaque, red) > 50, "the text's color is not drawn");
        assert_eq!(count(&opaque, green), 0, "the gradient covers the color");
    }

    /// `Readback::read` and `read_back` match an opaque `D2D1_ALPHA_MODE_IGNORE`
    /// source's pixel format so `CopyFromBitmap` succeeds, and normalize the
    /// undefined BGRX alpha byte to `255`.
    #[test]
    fn readback_reads_opaque_target_and_normalizes_alpha() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        let size = (16, 16);
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        let left = view(
            Some(&surface.root),
            2,
            ViewKind::View,
            rect(0.0, 0.0, 8.0, 16.0),
        );
        left.state_mut().style.background_color = Color::rgba(220, 40, 20, 255);
        let right = view(
            Some(&surface.root),
            3,
            ViewKind::View,
            rect(8.0, 0.0, 8.0, 16.0),
        );
        right.state_mut().style.background_color = Color::rgba(20, 80, 210, 255);

        let into = opaque_target(&gfx, size);
        draw_into(&surface, &gfx, &into, 1.0, false, None, None, None).unwrap();

        let sub = D2D_RECT_U {
            left: 4,
            top: 2,
            right: 12,
            bottom: 10,
        };
        let px = read_back(&gfx.dc, &into, sub).expect("read_back on opaque IGNORE target");
        assert_eq!((px.width, px.height), (8, 8));
        assert_eq!(px.data.len(), 8 * 8 * 4);
        for y in 0..8usize {
            for x in 0..8usize {
                let at = (y * 8 + x) * 4;
                let got = &px.data[at..at + 4];
                let want = if x < 4 {
                    [20, 40, 220, 255]
                } else {
                    [210, 80, 20, 255]
                };
                assert_eq!(got, want, "sub-rect pixel ({x}, {y})");
            }
        }

        // An `IGNORE` bitmap whose unused alpha byte is 0 must still read back
        // as opaque premultiplied BGRA (`alpha == 255`).
        let raw: Vec<u8> = [0x12u8, 0x34, 0x56, 0x00].repeat(4 * 4);
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_NONE,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        // SAFETY: `raw` holds 4 rows of 4 BGRA pixels (`pitch == 16`) for the
        // duration of `CreateBitmap`.
        let zero_alpha = unsafe {
            gfx.dc.CreateBitmap(
                D2D_SIZE_U {
                    width: 4,
                    height: 4,
                },
                Some(raw.as_ptr().cast()),
                4 * 4,
                &props,
            )
        }
        .unwrap();
        let mut readback = Readback::default();
        let normalized = readback
            .read(
                &gfx.dc,
                &zero_alpha,
                D2D_RECT_U {
                    left: 1,
                    top: 1,
                    right: 3,
                    bottom: 3,
                },
            )
            .expect("Readback::read on zero-alpha IGNORE bitmap");
        assert_eq!((normalized.width, normalized.height), (2, 2));
        for p in normalized.data.as_chunks::<4>().0 {
            assert_eq!(*p, [0x12, 0x34, 0x56, 0xff]);
        }
    }

    /// Reusing one `Readback` across `D2D1_ALPHA_MODE_IGNORE` and
    /// `D2D1_ALPHA_MODE_PREMULTIPLIED` sources of the same size switches the
    /// cached staging bitmap cleanly and preserves translucency on
    /// premultiplied sources.
    #[test]
    fn readback_switches_staging_format_across_opaque_and_premultiplied_targets() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        let size = (8, 8);
        let full = D2D_RECT_U {
            left: 0,
            top: 0,
            right: size.0,
            bottom: size.1,
        };

        // Opaque `IGNORE` source with raw zero alpha bytes.
        let raw: Vec<u8> = [0x30u8, 0x60, 0x90, 0x00].repeat((size.0 * size.1) as usize);
        let ignore_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_NONE,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        // SAFETY: `raw` holds `size.1` rows of `size.0` BGRA pixels for the
        // duration of `CreateBitmap`.
        let ignore_bmp = unsafe {
            gfx.dc.CreateBitmap(
                D2D_SIZE_U {
                    width: size.0,
                    height: size.1,
                },
                Some(raw.as_ptr().cast()),
                size.0 * 4,
                &ignore_props,
            )
        }
        .unwrap();

        // Translucent `PREMULTIPLIED` target of the exact same size.
        let premul_bmp = target(&gfx, size);
        let translucent = color_f(Color::rgba(200, 100, 50, 128));
        let (session, opaque) =
            DrawSession::begin(&gfx, &premul_bmp, 1.0, HWND::default(), Some(&translucent));
        assert!(!opaque);
        session.finish().unwrap();

        let mut readback = Readback::default();

        // 1. Read `IGNORE` -> alpha forced to 255.
        let px = readback
            .read(&gfx.dc, &ignore_bmp, full)
            .expect("first IGNORE read");
        assert_eq!(&px.data[..4], &[0x30, 0x60, 0x90, 0xff]);

        // 2. Reuse the same `Readback` on `PREMULTIPLIED` of the same size ->
        //    staging bitmap switches format and keeps real translucency.
        let px = readback
            .read(&gfx.dc, &premul_bmp, full)
            .expect("PREMULTIPLIED read after IGNORE at same size");
        let want_premul = [25u8, 50, 100, 128];
        for p in px.data.as_chunks::<4>().0 {
            assert!(
                p.iter()
                    .zip(want_premul.iter())
                    .all(|(a, b)| a.abs_diff(*b) <= 1),
                "expected premultiplied translucent BGRA ~{want_premul:?}, got {p:?}"
            );
        }

        // 3. Switch back to `IGNORE` at the same size -> alpha forced to 255 again.
        let px = readback
            .read(&gfx.dc, &ignore_bmp, full)
            .expect("second IGNORE read after PREMULTIPLIED at same size");
        for p in px.data.as_chunks::<4>().0 {
            assert_eq!(*p, [0x30, 0x60, 0x90, 0xff]);
        }
    }

    /// A composed item inside a rounded, clipping ancestor carries that
    /// ancestor's rounded rectangle in its placement (window pixels), so
    /// its visuals are cut to the same corners as nsh's drawing.
    #[test]
    fn a_composed_item_inherits_its_rounded_clipping_ancestor() {
        struct Item;
        impl Hosted for Item {
            fn draw(&self, _cx: &mut DrawCx<'_>, _size: (f32, f32)) {}
            fn composed(&self) -> bool {
                true
            }
            fn wants_clips(&self) -> bool {
                true
            }
        }

        let Ok(gfx) = gfx::get() else {
            return;
        };
        let surface = Surface::new(Default::default());
        surface.resized((200, 200), 1.0);
        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        let panel = view(
            Some(&surface.root),
            2,
            ViewKind::View,
            rect(10.0, 10.0, 150.0, 100.0),
        );
        {
            let mut s = panel.state_mut();
            s.style.overflow_hidden = true;
            s.style.border_radius = Points(12.0);
        }
        let host = view(
            Some(&panel),
            3,
            ViewKind::Native,
            rect(20.0, 20.0, 100.0, 60.0),
        );
        let item: Rc<dyn Hosted> = Rc::new(Item);
        host.state_mut().natives.push(crate::view::Native {
            item,
            rect: rect(0.0, 0.0, 100.0, 60.0),
        });

        let back = target(&gfx, (200, 200));
        let drawn = draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
        assert_eq!(drawn.composed.len(), 1);
        let at = &drawn.composed[0].at;
        assert_eq!(drawn.composed[0].clips.len(), 1);
        let clip = &drawn.composed[0].clips[0];
        assert_eq!(
            (
                clip.rect.left,
                clip.rect.top,
                clip.rect.right,
                clip.rect.bottom
            ),
            (10.0, 10.0, 160.0, 110.0)
        );
        assert_eq!(clip.radii, [12.0; 4]);
        assert_eq!(at.radii, [0.0; 4]);
    }

    /// An embedded item under a scaled ancestor lays out at the scaled
    /// size: its placement only translates, and its child window rect
    /// is that scaled size at that translation.
    #[test]
    fn an_embedded_item_is_scaled_by_its_layout_not_its_visual() {
        struct Item;
        impl Hosted for Item {
            fn draw(&self, _cx: &mut DrawCx<'_>, _size: (f32, f32)) {}
            fn composed(&self) -> bool {
                true
            }
            fn keeps_child_window(&self) -> bool {
                true
            }
        }

        let Ok(gfx) = gfx::get() else {
            return;
        };
        // (transforms, expected window-rect origin, expected size,
        // expected corner radii): scaled about the container's centre
        // (100, 100), the host's (20, 20)-(120, 80) box maps to
        // (-60, -60)-(140, 60) at 2x, to the AABB (60, 140)-(260, 260)
        // at -2x (both flips: the corner radii rotate too), and to
        // (-60, 20)-(140, 80) at scaleX 2 (radii scale with x).
        // Host corner radii in points: [TL 4, TR 8, BR 12, BL 16].
        for (transforms, origin, size, radii) in [
            (
                [(nsh_core::TransformKind::Scale, 2.0f32)].as_slice(),
                (-60, -60),
                (200, 120),
                [8.0, 16.0, 24.0, 32.0],
            ),
            (
                [(nsh_core::TransformKind::Scale, -2.0f32)].as_slice(),
                (60, 140),
                (200, 120),
                [24.0, 32.0, 8.0, 16.0],
            ),
            (
                [
                    (nsh_core::TransformKind::ScaleX, 2.0f32),
                    (nsh_core::TransformKind::ScaleY, 1.0f32),
                ]
                .as_slice(),
                (-60, 20),
                (200, 60),
                [8.0, 16.0, 24.0, 32.0],
            ),
            (
                [
                    (nsh_core::TransformKind::ScaleX, -2.0f32),
                    (nsh_core::TransformKind::ScaleY, 1.0f32),
                ]
                .as_slice(),
                (60, 20),
                (200, 60),
                [16.0, 8.0, 32.0, 24.0],
            ),
            (
                [
                    (nsh_core::TransformKind::ScaleX, 1.0f32),
                    (nsh_core::TransformKind::ScaleY, -2.0f32),
                ]
                .as_slice(),
                (20, 140),
                (100, 120),
                [16.0, 12.0, 8.0, 4.0],
            ),
        ] {
            let surface = Surface::new(Default::default());
            surface.resized((400, 400), 1.0);
            surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
            let container = view(
                Some(&surface.root),
                2,
                ViewKind::View,
                rect(0.0, 0.0, 200.0, 200.0),
            );
            {
                let mut transform = nsh_core::Transform::IDENTITY;
                for &(kind, value) in transforms {
                    transform.push(kind, value);
                }
                container.state_mut().style.transform = transform;
            }
            let host = view(
                Some(&container),
                3,
                ViewKind::Native,
                rect(20.0, 20.0, 100.0, 60.0),
            );
            {
                let mut s = host.state_mut();
                s.style.overflow_hidden = true;
                s.style.corner_radius = nsh_core::Corners {
                    top_left: Some(Points(4.0)),
                    top_right: Some(Points(8.0)),
                    bottom_right: Some(Points(12.0)),
                    bottom_left: Some(Points(16.0)),
                };
            }
            let item: Rc<dyn Hosted> = Rc::new(Item);
            host.state_mut().natives.push(crate::view::Native {
                item,
                rect: rect(0.0, 0.0, 100.0, 60.0),
            });

            let back = target(&gfx, (400, 400));
            let drawn = draw_into(&surface, &gfx, &back, 1.0, false, None, None, None).unwrap();
            assert_eq!(drawn.composed.len(), 1, "transforms {transforms:?}");
            let at = &drawn.composed[0].at;
            assert_eq!(
                (at.matrix.M11, at.matrix.M12, at.matrix.M21, at.matrix.M22),
                (1.0, 0.0, 0.0, 1.0),
                "transforms {transforms:?}"
            );
            assert_eq!(at.size, size, "transforms {transforms:?}");
            assert_eq!(at.radii, radii, "transforms {transforms:?}");
            assert_eq!(drawn.items.len(), 1, "transforms {transforms:?}");
            let rect = drawn.items[0].1;
            assert_eq!(
                (rect.right - rect.left, rect.bottom - rect.top),
                size,
                "transforms {transforms:?}"
            );
            assert_eq!((rect.left, rect.top), origin, "transforms {transforms:?}");
        }
    }
}
