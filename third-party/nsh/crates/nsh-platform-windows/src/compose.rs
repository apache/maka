//! Window composition: web views, and native components that bring a
//! visual of their own (`crate::native`), between the content nsh draws
//! below them and the content it draws above them. A component's visual
//! takes a web view's place below: it is stacked and placed the same way.
//!
//! A window without web views or composed components draws its whole tree
//! into its flip-model swap chain ([`crate::render::frame`]) and has no
//! composition at all, except a child of an NSH window (`AppView` embedded
//! in another NSH window), which is composition-shown from creation so
//! that it can later move into its host's tree. Otherwise the first web
//! view or composed component in a surface makes its [`Composition`]: a
//! DirectComposition target on the window, above the window's own swap
//! chain, whose root holds, bottom to top, each web view's visual
//! ([`Portal`], the WebView2 controller's root visual target) and after
//! each of them a layer ([`Layer`]: a composition swap chain the size of
//! the window, premultiplied alpha) with what nsh draws after that web
//! view in paint order:
//!
//! ```text
//! top     layer 1       later siblings, modals, dialogs, the dev overlay
//!         web view 1
//!         layer 0       what is painted between the two web views
//!         web view 0
//! bottom  swap chain    everything painted before the first web view
//! ```
//!
//! The tree is still drawn once per frame, in one pass: when the pass
//! reaches a web view it records where the view goes ([`Placement`]) and
//! the next thing it draws switches the context to the next layer
//! ([`crate::render::DrawCx::realize`]). A layer nothing is drawn into is
//! neither drawn, presented nor shown. The web views' visuals are clipped
//! to their clipping ancestors (window pixels) and their own rounded
//! corners, transformed like their views (any affine transform) and faded
//! with their opacity; the root is arranged again only when the order of
//! its visuals changed, and the whole change is one `Commit`.
//!
//! The layers' swap chains are made on the thread's Direct3D device and
//! made again after it is lost ([`crate::gfx::generation`]); the
//! DirectComposition device has no rendering device of its own (no
//! DirectComposition surfaces are used), so it survives a device loss.
//!
//! The target is in the window's lower composition slot, below its child
//! windows. While a see-through window shows backdrop views
//! (`windows={{ backdrop }}`), it moves to the upper slot, above them, and
//! the lower one holds the system's blur under those views
//! ([`crate::backdrop`]); it moves back after the last one.
//!
//! An embedded `AppView` ([`crate::native`]) shown in a host window has no
//! target of its own while it is shown there: its composition is nested
//! ([`Composition::new_nested`]) under the panel's portal in the host's
//! tree, so its web views and composed components stack inside the panel,
//! under whatever the host draws after it.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use windows::{
    Win32::{
        Foundation::HWND,
        Graphics::{
            Direct2D::{Common::D2D_RECT_F, ID2D1Bitmap1},
            DirectComposition::{
                DCompositionCreateDevice2, IDCompositionDesktopDevice, IDCompositionRectangleClip,
                IDCompositionTarget, IDCompositionVisual, IDCompositionVisual2,
                IDCompositionVisual3,
            },
            Dxgi::{
                Common::{
                    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN,
                    DXGI_SAMPLE_DESC,
                },
                CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, DXGI_PRESENT, DXGI_SCALING_STRETCH,
                DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIFactory2, IDXGISurface, IDXGISwapChain1,
            },
        },
    },
    core::{Interface, Result},
};
use windows_numerics::Matrix3x2;

use crate::gfx::{self, Gfx};

/// Where a frame put a composed item (a web view, a component's visual,
/// [`crate::NativeComponent::placed`]): what its visuals are set to.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Placement {
    /// The item's pixels (its own coordinates times the window's scale) to
    /// window pixels.
    pub matrix: Matrix3x2,
    /// Its size in pixels.
    pub size: (i32, i32),
    /// What its clipping ancestors leave visible (window pixels).
    pub clip: D2D_RECT_F,
    /// Its own corner radii in pixels (clockwise from the top left) when
    /// it clips its content, else zeros.
    pub radii: [f32; 4],
    pub(crate) continuous: bool,
    /// The opacity it is drawn with (its own and its ancestors').
    pub alpha: f32,
}

/// One clipping ancestor's rounded rectangle (window pixels): its bounds
/// and its corner radii (clockwise from the top left).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RoundedClip {
    pub(crate) rect: D2D_RECT_F,
    pub(crate) radii: [f32; 4],
}

impl Placement {
    /// Its window rectangle (pixels) when it is only translated, as
    /// WebView2's bounds (pop-ups and the IME are placed from them).
    #[cfg_attr(not(feature = "webview"), allow(dead_code))]
    pub(crate) fn bounds(&self) -> windows::Win32::Foundation::RECT {
        let left = self.matrix.M31.round() as i32;
        let top = self.matrix.M32.round() as i32;
        windows::Win32::Foundation::RECT {
            left,
            top,
            right: left + self.size.0,
            bottom: top + self.size.1,
        }
    }
}

/// Unique monotonic identifier for each [`Composition`] device instance.
static NEXT_COMPOSITION_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// The DirectComposition tree of one surface's window. Made with its first
/// web view or composed component, or at creation for a transparent
/// window and a child window of an NSH host's
/// ([`crate::window::create`] — kept with the window, and made anew when
/// an embedding is left); a nested tree has no window of its own. A
/// made-for-hosts tree is gone with the last web view or composed
/// component (each [`Portal`], and each composed component's item,
/// holds it).
pub(crate) struct Composition {
    id: u64,
    device: IDCompositionDesktopDevice,
    /// The window, and the target on it: in its lower slot, or in its
    /// upper one while it shows backdrops ([`Composition::backdrops_placed`]).
    /// An invalid window and no target: the tree is nested under a visual
    /// of another window's composition ([`Composition::new_nested`],
    /// `parent`).
    hwnd: HWND,
    target: RefCell<Option<IDCompositionTarget>>,
    /// The visual this tree's root hangs under while nested.
    parent: Option<IDCompositionVisual2>,
    topmost: Cell<bool>,
    root: IDCompositionVisual2,
    /// The layers made so far: layer `i` holds what is drawn after the
    /// `i`-th web view that something is drawn after.
    layers: RefCell<Vec<Layer>>,
    /// The root's visuals as last arranged, bottom to top.
    order: RefCell<Vec<IDCompositionVisual2>>,
    /// A transparent window's swap chain, below everything else
    /// ([`Composition::set_base`]).
    base: RefCell<Option<IDCompositionVisual2>>,
    /// The blur under the backdrop views the window shows, and whether it
    /// could not be made in this window (it is not tried again).
    backdrops: RefCell<Option<crate::backdrop::Backdrops>>,
    backdrops_failed: Cell<bool>,
    /// A nested composition's backdrop views were reported (logged once).
    nested_backdrops_logged: Cell<bool>,
    #[cfg(test)]
    release_count: Cell<u32>,
}

/// What nsh draws above a web view: a composition swap chain the size of
/// the window.
struct Layer {
    visual: IDCompositionVisual2,
    swap: Option<IDXGISwapChain1>,
    target: Option<ID2D1Bitmap1>,
    /// The scale of `target` (its DPI).
    scale: f32,
    /// Size in pixels.
    size: (u32, u32),
    /// The device generation `swap` was made in.
    generation: u64,
    /// Monotonic count of swap chains allocated for this layer, for tests
    /// verifying re-allocation without depending on COM heap address reuse.
    #[cfg(test)]
    swap_allocs: u64,
}

impl Composition {
    /// A composition for `hwnd` (above its swap chain, below its child
    /// windows).
    pub(crate) fn new(hwnd: HWND) -> Result<Rc<Composition>> {
        // SAFETY: plain DirectComposition calls on objects made here; no
        // rendering device (only swap chains are composed).
        unsafe {
            let device: IDCompositionDesktopDevice = DCompositionCreateDevice2(None)?;
            let target = device.CreateTargetForHwnd(hwnd, false)?;
            let root = device.CreateVisual()?;
            target.SetRoot(&root)?;
            device.Commit()?;
            Ok(Self::made(device, hwnd, Some(target), None, root))
        }
    }

    /// A composition with no window of its own: its root hangs under
    /// `parent`, a visual of `host`'s device (an embedded surface's tree
    /// inside its host window's, [`crate::surface::Surface::embed_under`]).
    /// Its layers, portals and base swap chain are made on that device and
    /// stacked by [`Composition::arrange`] as any composition's are.
    pub(crate) fn new_nested(
        host: &Composition,
        parent: &IDCompositionVisual2,
    ) -> Result<Rc<Composition>> {
        // SAFETY: plain calls on the host's live device and tree.
        unsafe {
            let device = host.device.clone();
            let root = device.CreateVisual()?;
            parent.AddVisual(&root, true, None)?;
            if let Err(err) = device.Commit() {
                let _ = parent.RemoveVisual(&root);
                return Err(err);
            }
            Ok(Self::made(
                device,
                HWND::default(),
                None,
                Some(parent.clone()),
                root,
            ))
        }
    }

    fn made(
        device: IDCompositionDesktopDevice,
        hwnd: HWND,
        target: Option<IDCompositionTarget>,
        parent: Option<IDCompositionVisual2>,
        root: IDCompositionVisual2,
    ) -> Rc<Composition> {
        Rc::new(Composition {
            id: NEXT_COMPOSITION_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            device,
            hwnd,
            target: RefCell::new(target),
            parent,
            topmost: Cell::new(false),
            root,
            layers: RefCell::default(),
            order: RefCell::default(),
            base: RefCell::default(),
            backdrops: RefCell::default(),
            backdrops_failed: Cell::new(false),
            nested_backdrops_logged: Cell::new(false),
            #[cfg(test)]
            release_count: Cell::new(0),
        })
    }

    /// Takes this tree out of its window (or out of its parent visual,
    /// nested): nothing of it shows until it is put back.
    pub(crate) fn detach(&self) {
        // SAFETY: plain calls on the live tree, on its thread.
        unsafe {
            if let Some(target) = self.target.borrow().as_ref() {
                let _ = target.SetRoot(None);
            } else if let Some(parent) = &self.parent {
                let _ = parent.RemoveVisual(&self.root);
            }
            let _ = self.device.Commit();
        }
    }

    /// Whether this tree is nested under another composition's visual
    /// ([`Composition::new_nested`]) rather than on a window of its own.
    #[cfg(test)]
    pub(crate) fn nested(&self) -> bool {
        self.parent.is_some()
    }

    /// The bitmap layer `index` is drawn into this frame (made, resized or
    /// made again as needed), at `size` pixels and `scale`.
    pub(crate) fn layer_target(
        &self,
        gfx: &Gfx,
        index: usize,
        size: (u32, u32),
        scale: f32,
    ) -> Result<ID2D1Bitmap1> {
        let mut layers = self.layers.borrow_mut();
        while layers.len() <= index {
            // SAFETY: a plain call on the live device.
            let visual = unsafe { self.device.CreateVisual()? };
            layers.push(Layer {
                visual,
                swap: None,
                target: None,
                scale: 0.0,
                size: (0, 0),
                generation: 0,
                #[cfg(test)]
                swap_allocs: 0,
            });
        }
        let layer = &mut layers[index];
        let size = (size.0.max(1), size.1.max(1));
        if layer.generation != gfx::generation() {
            layer.target = None;
            layer.swap = None;
        }
        if layer.swap.is_none() {
            let swap = composition_swap_chain(gfx, size, DXGI_SWAP_CHAIN_FLAG(0))?;
            // SAFETY: plain calls on live objects of this thread.
            unsafe { layer.visual.SetContent(&swap)? };
            layer.swap = Some(swap);
            layer.size = size;
            layer.generation = gfx::generation();
            #[cfg(test)]
            {
                layer.swap_allocs += 1;
            }
        }
        let Some(swap) = layer.swap.clone() else {
            unreachable!("made above")
        };
        if layer.size != size {
            layer.target = None;
            // SAFETY: the layer's buffers are not referenced anymore (its
            // target bitmap is dropped, and the device context draws into
            // another target).
            unsafe {
                swap.ResizeBuffers(
                    0,
                    size.0,
                    size.1,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )?
            };
            layer.size = size;
        }
        if (layer.scale - scale).abs() > f32::EPSILON {
            layer.target = None;
            layer.scale = scale;
        }
        if let Some(t) = &layer.target {
            return Ok(t.clone());
        }
        // SAFETY: COM calls on live objects; buffer 0 exists.
        let bitmap = unsafe {
            let surface: IDXGISurface = swap.GetBuffer(0)?;
            gfx.dc
                .CreateBitmapFromDxgiSurface(&surface, Some(&gfx::target_properties(scale, true)))?
        };
        layer.target = Some(bitmap.clone());
        Ok(bitmap)
    }

    /// Its device, on which composed components make their visuals.
    pub(crate) fn device(&self) -> &IDCompositionDesktopDevice {
        &self.device
    }

    /// Shows what was drawn into the first `used` layers.
    pub(crate) fn present(&self, used: usize) -> Result<()> {
        for layer in self.layers.borrow().iter().take(used) {
            if let Some(swap) = &layer.swap {
                // Not synchronized: the window's own swap chain paces the
                // frames of all of them (`gfx::SwapChain::ready`).
                // SAFETY: a COM call on a live swap chain.
                unsafe { swap.Present(0, DXGI_PRESENT(0)).ok()? };
            }
        }
        Ok(())
    }

    /// Monotonic identifier unique to this DirectComposition instance.
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    /// Stacks the web views' visuals (bottom to top) with the layers drawn
    /// this frame: `layers[i]` is how many web views are below layer `i`.
    /// Entries that are `None` (an item not yet bound to this window) keep
    /// their index for layer ordering without inserting a foreign visual.
    /// Commits the frame's changes (the visuals' placements too).
    pub(crate) fn arrange(&self, portals: &[Option<IDCompositionVisual2>], layers: &[usize]) {
        let order: Vec<IDCompositionVisual2> = {
            let made = self.layers.borrow();
            let mut out = Vec::with_capacity(portals.len() + layers.len());
            let mut next = 0;
            for (i, portal) in portals.iter().enumerate() {
                if let Some(portal) = portal {
                    out.push(portal.clone());
                }
                while next < layers.len() && layers[next] <= i + 1 {
                    if let Some(l) = made.get(next) {
                        out.push(l.visual.clone());
                    }
                    next += 1;
                }
            }
            // Layers above web views that were dropped (in a subtree drawn
            // with perspective) go on top.
            out.extend(
                made.iter()
                    .take(layers.len())
                    .skip(next)
                    .map(|l| l.visual.clone()),
            );
            out
        };
        let same = {
            let old = self.order.borrow();
            old.len() == order.len()
                && old
                    .iter()
                    .zip(&order)
                    .all(|(a, b)| a.as_raw() == b.as_raw())
        };
        // SAFETY: plain calls on the live tree, on its thread.
        unsafe {
            if !same {
                let _ = self.root.RemoveAllVisuals();
                let base = self.base.borrow();
                let mut below: Option<&IDCompositionVisual> = None;
                if let Some(base) = &*base {
                    let _ = self.root.AddVisual(base, true, None);
                    below = Some(base);
                }
                for visual in &order {
                    // Above the one added before it: with no reference,
                    // `insertAbove` puts a visual below all its siblings.
                    let _ = self.root.AddVisual(visual, true, below);
                    below = Some(visual);
                }
                *self.order.borrow_mut() = order;
            }
            if let Err(err) = self.device.Commit() {
                log::warn!("compose: commit failed: {err}");
            }
        }
    }

    /// How many visuals the last `arrange` put in the tree.
    #[cfg(test)]
    pub(crate) fn arranged_count(&self) -> usize {
        self.order.borrow().len()
    }

    /// Shows `swap` (a transparent window's own swap chain, made again
    /// after a device loss) at the bottom of the tree, below the web views
    /// and their layers.
    pub(crate) fn set_base(&self, swap: &IDXGISwapChain1) -> Result<()> {
        let mut base = self.base.borrow_mut();
        // SAFETY: plain calls on the live device and tree, on its thread.
        unsafe {
            let visual = match &*base {
                Some(v) => v.clone(),
                None => {
                    let v = self.device.CreateVisual()?;
                    // With no reference, `insertAbove` puts it below all
                    // its siblings.
                    self.root.AddVisual(&v, true, None)?;
                    *base = Some(v.clone());
                    v
                }
            };
            visual.SetContent(swap)?;
            self.device.Commit()
        }
    }

    /// A swap chain is shown at the bottom ([`Composition::set_base`]).
    #[cfg(test)]
    pub(crate) fn has_base(&self) -> bool {
        self.base.borrow().is_some()
    }

    /// Shows the system's blur under the backdrop views a frame drew, at
    /// `at` ([`crate::backdrop`]): with the first, the target moves to the
    /// window's upper slot and the blur takes the lower one; after the
    /// last, the target moves back. A window where the blur cannot be made
    /// shows none from then on, its views' own backgrounds as before.
    pub(crate) fn backdrops_placed(&self, at: &[Placement]) {
        // Only the window root owns the two HWND composition slots.
        if self.target.borrow().is_none() {
            if self.parent.is_some()
                && !at.is_empty()
                && !self.nested_backdrops_logged.replace(true)
            {
                log::warn!("compose: no backdrop in a nested composition");
            }
            return;
        }
        let mut backdrops = self.backdrops.borrow_mut();
        if at.is_empty() {
            if backdrops.is_some() {
                // Closes the blur's target first: the tree goes back to its slot.
                *backdrops = None;
                self.move_down();
            }
            return;
        }
        if backdrops.is_none() {
            if self.backdrops_failed.get() {
                return;
            }
            match self
                .set_topmost(true)
                .and_then(|()| crate::backdrop::Backdrops::new(self.hwnd))
            {
                Ok(b) => *backdrops = Some(b),
                Err(err) => {
                    drop(backdrops);
                    self.give_up(&err);
                    return;
                }
            }
        }
        if let Some(b) = backdrops.as_mut()
            && let Err(err) = b.place(at)
        {
            *backdrops = None;
            drop(backdrops);
            self.give_up(&err);
        }
    }

    /// A blur that could not be made or placed: logged once, not tried
    /// again in this window, and the tree goes back below the child windows.
    fn give_up(&self, err: &windows::core::Error) {
        log::warn!("compose: no backdrop in this window: {err}");
        self.backdrops_failed.set(true);
        self.move_down();
    }

    fn move_down(&self) {
        if let Err(err) = self.set_topmost(false) {
            log::warn!("compose: target not moved back below child windows: {err}");
        }
    }

    /// The window shows backdrops: its frames are drawn whole, as they
    /// find where the views are.
    pub(crate) fn has_backdrops(&self) -> bool {
        self.backdrops.borrow().is_some()
    }

    /// The target is in the window's upper slot.
    #[cfg(test)]
    pub(crate) fn topmost(&self) -> bool {
        self.topmost.get()
    }

    /// Moves the tree to a target in the window's upper slot (`topmost`),
    /// above its child windows, or its lower one, in one commit.
    fn set_topmost(&self, topmost: bool) -> Result<()> {
        if self.topmost.get() == topmost {
            return Ok(());
        }
        // SAFETY: plain calls on the live device, targets and tree, on
        // their thread; the old target is released once the root moved.
        unsafe {
            let old = self.target.borrow().clone();
            let Some(old) = old else {
                return Ok(());
            };
            let target = self.device.CreateTargetForHwnd(self.hwnd, topmost)?;
            old.SetRoot(None)?;
            if let Err(err) = target
                .SetRoot(&self.root)
                .and_then(|()| self.device.Commit())
            {
                // The tree stays where it was rather than leave the window empty.
                let _ = target.SetRoot(None);
                let _ = old.SetRoot(&self.root);
                return Err(err);
            }
            *self.target.borrow_mut() = Some(target);
        }
        self.topmost.set(topmost);
        Ok(())
    }

    /// Drops what lives on the lost device (the layers' swap chains).
    pub(crate) fn device_lost(&self) {
        for layer in self.layers.borrow_mut().iter_mut() {
            layer.target = None;
            layer.swap = None;
            // SAFETY: a plain call on a live visual.
            let _ = unsafe { layer.visual.SetContent(None) };
        }
    }

    /// Detaches the base swap chain and drops layer swap chains (e.g. while a
    /// window is hidden or minimized) so DWM and DXGI release their back
    /// buffers until the window paints again.
    pub(crate) fn release_surfaces(&self) {
        #[cfg(test)]
        self.release_count.set(self.release_count.get() + 1);
        let mut changed = false;
        if let Some(base) = self.base.borrow().as_ref() {
            // SAFETY: a plain call on a live visual.
            let _ = unsafe { base.SetContent(None) };
            changed = true;
        }
        for layer in self.layers.borrow_mut().iter_mut() {
            let had_target = layer.target.take().is_some();
            let had_swap = layer.swap.take().is_some();
            if had_target || had_swap {
                // SAFETY: a plain call on a live visual.
                let _ = unsafe { layer.visual.SetContent(None) };
                changed = true;
            }
        }
        if changed {
            // SAFETY: a plain call on the live device.
            let _ = unsafe { self.device.Commit() };
        }
    }

    #[cfg(test)]
    pub(crate) fn release_count_for_test(&self) -> u32 {
        self.release_count.get()
    }

    #[cfg(test)]
    pub(crate) fn order_len_for_test(&self) -> usize {
        self.order.borrow().len()
    }

    /// Returns `(has_target, swap_alloc_id)` for overlay `layer` `index`.
    #[cfg(test)]
    pub(crate) fn layer_state_for_test(&self, index: usize) -> Option<(bool, Option<u64>)> {
        let layers = self.layers.borrow();
        let layer = layers.get(index)?;
        Some((
            layer.target.is_some(),
            layer.swap.as_ref().map(|_| layer.swap_allocs),
        ))
    }

    /// Waits for DWM to process committed DirectComposition updates.
    #[cfg(test)]
    pub(crate) fn wait_for_commit_for_test(&self) {
        // SAFETY: plain call on the live DirectComposition device.
        let _ = unsafe { self.device.WaitForCommitCompletion() };
    }

    /// Detaches overlay layer `index`'s visual without dropping its swap chain
    /// (for negative-control pixel verification of detached composition visuals).
    #[cfg(test)]
    pub(crate) fn detach_layer_visual_for_test(&self, index: usize) {
        let layers = self.layers.borrow();
        if let Some(layer) = layers.get(index) {
            // SAFETY: plain calls on the live visual and device.
            unsafe {
                let _ = layer.visual.SetContent(None);
                let _ = self.device.Commit();
            }
        }
    }
}

/// A swap chain for composition of `size` pixels, premultiplied, made with
/// `flags` (a window's base: [`gfx::SWAP_CHAIN_FLAGS`], paced; a layer's:
/// none, presented with the base).
pub(crate) fn composition_swap_chain(
    gfx: &Gfx,
    size: (u32, u32),
    flags: DXGI_SWAP_CHAIN_FLAG,
) -> Result<IDXGISwapChain1> {
    // SAFETY: plain factory creation.
    let factory: IDXGIFactory2 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))? };
    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: size.0,
        Height: size.1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        Stereo: false.into(),
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
        Flags: flags.0 as u32,
    };
    // SAFETY: a valid description on the live device.
    unsafe { factory.CreateSwapChainForComposition(&gfx.d3d, &desc, None) }
}

/// A web view's visuals: an outer one with its ancestors' clip (window
/// pixels) and its opacity, holding an inner one with its transform and
/// rounded corners, which WebView2 draws the page into. Between them hang
/// one clipped visual per rounded clipping ancestor, so an ancestor's
/// corners cut the page as they cut nsh's own drawing.
#[cfg_attr(not(feature = "webview"), allow(dead_code))]
pub(crate) struct Portal {
    /// Keeps the window's composition alive while it contains this item.
    composition: Rc<Composition>,
    outer: IDCompositionVisual2,
    inner: IDCompositionVisual2,
    corners: IDCompositionRectangleClip,
    /// The ancestor-clip visuals between `outer` and `inner`, made as
    /// placements first need them and kept (disabled past the last one a
    /// placement uses).
    clips: RefCell<Vec<(IDCompositionVisual2, IDCompositionRectangleClip)>>,
    /// Making more ancestor-clip visuals failed (logged once): no
    /// further growth is tried for this portal.
    clips_failed: Cell<bool>,
    /// What was applied last (placement and its ancestors' clips).
    applied: RefCell<Option<(Placement, Rc<[RoundedClip]>)>>,
}

impl Portal {
    /// Visuals in the owning window's composition.
    pub(crate) fn new(composition: Rc<Composition>) -> Result<Portal> {
        // SAFETY: plain calls on the live device and the visuals made here.
        unsafe {
            let device = &composition.device;
            let outer = device.CreateVisual()?;
            let inner = device.CreateVisual()?;
            let corners = device.CreateRectangleClip()?;
            inner.SetClip(&corners)?;
            outer.AddVisual(&inner, true, None)?;
            Ok(Portal {
                outer,
                inner,
                corners,
                clips: RefCell::default(),
                clips_failed: Cell::new(false),
                applied: RefCell::default(),
                composition,
            })
        }
    }

    pub(crate) fn owner(&self) -> HWND {
        self.composition.hwnd
    }

    pub(crate) fn placement(&self) -> Option<Placement> {
        self.applied.borrow().as_ref().map(|(p, _)| *p)
    }

    pub(crate) fn subtree(&self) -> Rc<Composition> {
        Composition::made(
            self.composition.device.clone(),
            self.owner(),
            None,
            None,
            self.inner.clone(),
        )
    }

    /// The visual WebView2 draws into (its root visual target).
    #[cfg(feature = "webview")]
    pub(crate) fn target(&self) -> &IDCompositionVisual2 {
        &self.inner
    }

    /// The visual the composition stacks.
    pub(crate) fn visual(&self) -> &IDCompositionVisual2 {
        &self.outer
    }

    /// Commits the composition after WebView2 took the target
    /// (`SetRootVisualTarget`): the page shows only once the device
    /// commits, and a window that draws no new frame (a static page,
    /// nothing animating) would otherwise never commit it.
    #[cfg(feature = "webview")]
    pub(crate) fn commit(&self) {
        // SAFETY: a plain call on the live device, on its thread.
        if let Err(err) = unsafe { self.composition.device.Commit() } {
            log::warn!("compose: commit failed: {err}");
        }
    }

    /// Puts the visuals at `p` under its clipping ancestors' rounded
    /// rectangles `clips` (committed by [`Composition::arrange`]).
    pub(crate) fn place(&self, p: &Placement, clips: &[RoundedClip]) {
        if self
            .applied
            .borrow()
            .as_ref()
            .is_some_and(|(old, old_clips)| old == p && old_clips.as_ref() == clips)
        {
            return;
        }
        // Recorded below, after applying: a placement whose clip visuals
        // could not be made is tried again at the next frame.
        let clips_done = self.place_clips(clips);
        let (w, h) = (p.size.0 as f32, p.size.1 as f32);
        // SAFETY: plain calls on the live visuals, on their thread.
        unsafe {
            let _ = self.inner.SetTransform2(&p.matrix);
            Self::set_clip(
                &self.corners,
                &D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: w,
                    bottom: h,
                },
                p.radii,
            );
            let _ = self.outer.SetClip2(&p.clip);
            if let Ok(v) = self.outer.cast::<IDCompositionVisual3>() {
                let _ = v.SetOpacity2(p.alpha.clamp(0.0, 1.0));
            }
        }
        if clips_done {
            *self.applied.borrow_mut() = Some((*p, Rc::from(clips)));
        } else {
            // The visuals already moved: no stale record may survive.
            *self.applied.borrow_mut() = None;
        }
    }

    fn set_clip(clip: &IDCompositionRectangleClip, rect: &D2D_RECT_F, radii: [f32; 4]) {
        // SAFETY: plain calls on a live clip, on its thread.
        unsafe {
            let _ = clip.SetLeft2(rect.left);
            let _ = clip.SetTop2(rect.top);
            let _ = clip.SetRight2(rect.right);
            let _ = clip.SetBottom2(rect.bottom);
            let [tl, tr, br, bl] = radii;
            let _ = clip.SetTopLeftRadiusX2(tl);
            let _ = clip.SetTopLeftRadiusY2(tl);
            let _ = clip.SetTopRightRadiusX2(tr);
            let _ = clip.SetTopRightRadiusY2(tr);
            let _ = clip.SetBottomRightRadiusX2(br);
            let _ = clip.SetBottomRightRadiusY2(br);
            let _ = clip.SetBottomLeftRadiusX2(bl);
            let _ = clip.SetBottomLeftRadiusY2(bl);
        }
    }

    /// Puts the ancestor-clip visuals between `outer` and `inner` at
    /// `clips` (window pixels; identities: no transform of their own):
    /// made as a placement first needs more of them than any before it,
    /// and disabled (an unbounded clip) past the last one it uses.
    fn place_clips(&self, clips: &[RoundedClip]) -> bool {
        let mut pool = self.clips.borrow_mut();
        // SAFETY: plain calls on the live visuals, on their thread.
        unsafe {
            let grow = pool.len() < clips.len() && !self.clips_failed.get();
            while pool.len() < clips.len() && !self.clips_failed.get() {
                let visual = self.composition.device.CreateVisual();
                let clip = self.composition.device.CreateRectangleClip();
                let (Ok(visual), Ok(clip)) = (visual, clip) else {
                    log::warn!("compose: no ancestor clip visual for a portal");
                    self.clips_failed.set(true);
                    break;
                };
                if visual.SetClip(&clip).is_err() {
                    if !self.clips_failed.replace(true) {
                        log::warn!("compose: no ancestor clip visual for a portal");
                    }
                    break;
                }
                pool.push((visual, clip));
            }
            if grow && !pool.is_empty() {
                // Rehangs the chain outer -> clips... -> inner (the inner's
                // content and tree below it are untouched by the move).
                if let Err(err) = self.outer.RemoveAllVisuals() {
                    log::warn!("compose: cannot rehang a portal's clips: {err}");
                }
                let mut parent = self.outer.clone();
                for (visual, _) in pool.iter() {
                    if let Err(err) = parent.AddVisual(visual, true, None) {
                        log::warn!("compose: cannot rehang a portal's clips: {err}");
                        break;
                    }
                    parent = visual.clone();
                }
                if (parent.as_raw() == self.outer.as_raw()
                    || pool
                        .last()
                        .is_some_and(|(v, _)| parent.as_raw() == v.as_raw()))
                    && let Err(err) = parent.AddVisual(&self.inner, true, None)
                {
                    log::warn!("compose: cannot rehang a portal's clips: {err}");
                }
            }
            for (i, (_, clip)) in pool.iter().enumerate() {
                let (rect, radii) = match clips.get(i) {
                    Some(c) => (&c.rect, c.radii),
                    // Disabled: clipped to a rectangle far past the window.
                    None => (
                        &D2D_RECT_F {
                            left: -1.0e7,
                            top: -1.0e7,
                            right: 1.0e7,
                            bottom: 1.0e7,
                        },
                        [0.0; 4],
                    ),
                };
                Self::set_clip(clip, rect, radii);
            }
            pool.len() >= clips.len()
        }
    }

    /// The item was not drawn: its visual is out of the tree until it
    /// is drawn again (the next arrangement leaves it out).
    pub(crate) fn hidden(&self) {
        *self.applied.borrow_mut() = None;
    }
}

/// The intersection of two rectangles (empty ones have `right <= left`).
pub(crate) fn intersect(a: D2D_RECT_F, b: D2D_RECT_F) -> D2D_RECT_F {
    D2D_RECT_F {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    }
}

/// True when `r` covers no pixel.
pub(crate) fn is_empty(r: &D2D_RECT_F) -> bool {
    r.right <= r.left || r.bottom <= r.top
}

/// The bounds of `r` mapped by `m`.
pub(crate) fn map_bounds(m: &Matrix3x2, r: &D2D_RECT_F) -> D2D_RECT_F {
    let corners = [
        (r.left, r.top),
        (r.right, r.top),
        (r.right, r.bottom),
        (r.left, r.bottom),
    ];
    let mut out = D2D_RECT_F {
        left: f32::MAX,
        top: f32::MAX,
        right: f32::MIN,
        bottom: f32::MIN,
    };
    for (x, y) in corners {
        let px = x * m.M11 + y * m.M21 + m.M31;
        let py = x * m.M12 + y * m.M22 + m.M32;
        out.left = out.left.min(px);
        out.top = out.top.min(py);
        out.right = out.right.max(px);
        out.bottom = out.bottom.max(py);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
        D2D_RECT_F {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn maps_and_intersects_rects() {
        let m = Matrix3x2 {
            M11: 0.0,
            M12: 1.0,
            M21: -1.0,
            M22: 0.0,
            M31: 10.0,
            M32: 0.0,
        };
        // A quarter turn, then 10 to the right.
        assert_eq!(
            map_bounds(&m, &r(0.0, 0.0, 4.0, 2.0)),
            r(8.0, 0.0, 10.0, 4.0)
        );
        assert_eq!(
            intersect(r(0.0, 0.0, 10.0, 10.0), r(5.0, 5.0, 20.0, 20.0)),
            r(5.0, 5.0, 10.0, 10.0)
        );
        assert!(is_empty(&intersect(
            r(0.0, 0.0, 10.0, 10.0),
            r(10.0, 0.0, 20.0, 10.0)
        )));
    }

    /// A see-through window's composition, and its window.
    fn see_through() -> (Rc<crate::app::AppView>, Rc<Composition>) {
        let app = crate::app::AppView::new(
            None,
            crate::app::AppOptions {
                size: (200, 120),
                transparent: true,
                skip_taskbar: true,
                ..Default::default()
            },
        )
        .unwrap();
        let c = app
            .surface()
            .base
            .borrow()
            .clone()
            .expect("a see-through window's composition");
        (app, c)
    }

    /// Where a frame drew a 100 by 50 pixel card with rounded corners.
    fn card() -> Placement {
        Placement {
            matrix: Matrix3x2::translation(10.0, 10.0),
            size: (100, 50),
            clip: r(0.0, 0.0, 200.0, 120.0),
            radii: [8.0; 4],
            continuous: false,
            alpha: 1.0,
        }
    }

    /// A device of the test's own, to try the window's slots with.
    fn other_device() -> IDCompositionDesktopDevice {
        // SAFETY: a plain call.
        unsafe { DCompositionCreateDevice2(None) }.unwrap()
    }

    /// With the first backdrop view the target moves above the window's
    /// child windows and the blur takes the slot below them; after the
    /// last the target moves back down and the slot above is free again.
    #[test]
    fn backdrops_move_the_target_up_and_back() {
        if !crate::backdrop::supported() {
            return;
        }
        let (app, c) = see_through();
        let hwnd = app.hwnd();
        assert!(!c.topmost());
        c.backdrops_placed(&[card()]);
        assert!(c.topmost());
        assert!(c.has_backdrops());
        // Change only the curve, then move the same clip and switch back.
        let smooth = Placement {
            continuous: true,
            ..card()
        };
        c.backdrops_placed(std::slice::from_ref(&smooth));
        assert!(c.has_backdrops());
        c.backdrops_placed(&[Placement {
            matrix: Matrix3x2::translation(20.0, 10.0),
            ..smooth
        }]);
        assert!(c.has_backdrops());
        c.backdrops_placed(&[card()]);
        assert!(c.has_backdrops());
        let other = other_device();
        // SAFETY: plain calls on the test's own device and window.
        unsafe {
            assert!(other.CreateTargetForHwnd(hwnd, true).is_err());
            assert!(other.CreateTargetForHwnd(hwnd, false).is_err());
        }
        c.backdrops_placed(&[]);
        assert!(!c.topmost());
        assert!(!c.has_backdrops());
        // SAFETY: as above.
        unsafe {
            assert!(other.CreateTargetForHwnd(hwnd, true).is_ok());
            assert!(other.CreateTargetForHwnd(hwnd, false).is_err());
        }
        app.stop();
        // SAFETY: the test's own window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd) };
    }

    /// A window whose slot above its child windows is taken shows no blur
    /// and keeps its target below them, and does not try again once the
    /// slot is free.
    #[test]
    fn a_backdrop_that_cannot_be_made_is_not_tried_again() {
        if !crate::backdrop::supported() {
            return;
        }
        let (app, c) = see_through();
        let hwnd = app.hwnd();
        let other = other_device();
        // SAFETY: a plain call on the test's own device and window.
        let taken = unsafe { other.CreateTargetForHwnd(hwnd, true) }.unwrap();
        c.backdrops_placed(&[card()]);
        assert!(!c.topmost());
        assert!(!c.has_backdrops());
        drop(taken);
        c.backdrops_placed(&[card()]);
        assert!(!c.topmost());
        assert!(!c.has_backdrops());
        app.stop();
        // SAFETY: the test's own window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd) };
    }

    /// A blur that can no longer be placed is dropped and the target moves
    /// back below the child windows.
    #[test]
    fn a_backdrop_that_cannot_be_placed_is_given_up() {
        if !crate::backdrop::supported() {
            return;
        }
        let (app, c) = see_through();
        c.backdrops_placed(&[card()]);
        assert!(c.has_backdrops());
        crate::backdrop::close_compositor();
        let moved = Placement {
            matrix: Matrix3x2::translation(20.0, 10.0),
            ..card()
        };
        c.backdrops_placed(&[moved]);
        assert!(!c.has_backdrops());
        assert!(!c.topmost());
        c.backdrops_placed(&[card()]);
        assert!(!c.has_backdrops());
        assert!(!c.topmost());
        app.stop();
        // SAFETY: the test's own window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    /// The last view of a thread closes with its blur showing: the thread's
    /// compositor goes with it, and a view opened later shows blurs again.
    #[test]
    fn closing_the_last_view_releases_the_compositor() {
        if !crate::backdrop::supported() {
            return;
        }
        std::thread::spawn(|| {
            for _ in 0..2 {
                let (app, c) = see_through();
                c.backdrops_placed(&[card()]);
                assert!(c.has_backdrops());
                assert!(crate::backdrop::is_cached());
                let hwnd = app.hwnd();
                drop(c);
                app.stop();
                drop(app);
                // SAFETY: the test's own window.
                let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd) };
                assert!(!crate::backdrop::is_cached());
            }
        })
        .join()
        .expect("isolated backdrop thread panicked");
    }

    #[test]
    fn places_bounds_at_the_translation() {
        let p = Placement {
            matrix: Matrix3x2::translation(10.4, 20.6),
            size: (100, 50),
            clip: r(0.0, 0.0, 1.0, 1.0),
            radii: [0.0; 4],
            continuous: false,
            alpha: 1.0,
        };
        let b = p.bounds();
        assert_eq!((b.left, b.top, b.right, b.bottom), (10, 21, 110, 71));
    }

    /// A portal hangs one clipped visual per rounded clipping ancestor
    /// between its outer and inner visuals, made as placements first need
    /// them.
    #[test]
    fn a_portal_clips_to_its_rounded_ancestors() {
        let (app, c) = see_through();
        let portal = Portal::new(c.clone()).unwrap();
        let clip = |left: f32| RoundedClip {
            rect: r(left, 0.0, left + 100.0, 50.0),
            radii: [6.0; 4],
        };
        let at = card();
        portal.place(&at, &[clip(0.0), clip(10.0)]);
        assert_eq!(portal.clips.borrow().len(), 2);
        // Fewer ancestors than the pool: the extra visuals stay, disabled.
        portal.place(&at, &[clip(20.0)]);
        assert_eq!(portal.clips.borrow().len(), 2);
        // More ancestors than before: the pool grows.
        let three = [clip(0.0), clip(10.0), clip(20.0)];
        portal.place(&at, &three);
        assert_eq!(portal.clips.borrow().len(), 3);
        let applied = portal.applied.borrow();
        let (placed, clips) = applied.as_ref().expect("place recorded");
        assert_eq!(*placed, at);
        assert_eq!(clips.as_ref(), three.as_slice());
        drop(applied);
        portal.hidden();

        let nested = Composition::new_nested(&c, portal.target()).unwrap();
        assert!(nested.nested());
        assert!(!c.nested());
        nested.detach();
        app.stop();
        // SAFETY: the test's own window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn release_surfaces_drops_both_layer_target_and_swap_and_restores() {
        let Ok(gfx) = crate::gfx::get() else {
            return;
        };
        let (app, c) = see_through();
        let target = c.layer_target(&gfx, 0, (64, 64), 1.0).unwrap();
        drop(target);
        {
            let layers = c.layers.borrow();
            assert_eq!(layers.len(), 1);
            assert!(layers[0].target.is_some());
            assert!(layers[0].swap.is_some());
        }
        // Single release must drop BOTH target and swap (no short-circuiting
        // `||`) so the next `layer_target` creates a fresh swap chain and
        // reattaches it via `SetContent`.
        c.release_surfaces();
        {
            let layers = c.layers.borrow();
            assert!(layers[0].target.is_none());
            assert!(layers[0].swap.is_none());
        }
        let restored = c.layer_target(&gfx, 0, (64, 64), 1.0).unwrap();
        drop(restored);
        {
            let layers = c.layers.borrow();
            assert!(layers[0].target.is_some());
            assert!(layers[0].swap.is_some());
        }
        app.stop();
        // SAFETY: the test's own window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    /// Releasing the last hosted item queues a whole frame that takes
    /// the arranged layers out of a kept (`base`) tree: until that
    /// frame draws they stay (no blank frame), after it they are gone
    /// (a frame without a composition never arranges).
    #[test]
    fn closing_the_last_host_takes_layers_out_of_a_kept_tree() {
        struct StubItem(IDCompositionVisual2);

        impl crate::view::Hosted for StubItem {
            fn draw(&self, _cx: &mut crate::render::DrawCx<'_>, _size: (f32, f32)) {}
            fn composed(&self) -> bool {
                true
            }
            fn visual(&self) -> Option<IDCompositionVisual2> {
                Some(self.0.clone())
            }
        }

        let (app, c) = see_through();
        let surface = app.surface();
        surface.compose().expect("the base is picked up");
        // SAFETY: a visual on the test's own device.
        let visual = unsafe { c.device().CreateVisual() }.unwrap();
        let view = crate::view::NshView::new(9, nsh_core::ViewKind::View);
        view.insert_before(&surface.root, None);
        {
            let mut s = view.state_mut();
            s.frame = crate::geom::rect(10.0, 10.0, 100.0, 50.0);
            s.natives.push(crate::view::Native {
                item: Rc::new(StubItem(visual)) as Rc<dyn crate::view::Hosted>,
                rect: crate::geom::rect(10.0, 10.0, 100.0, 50.0),
            });
        }
        surface.root.state_mut().frame = crate::geom::rect(0.0, 0.0, 200.0, 120.0);
        surface.paint();
        let arranged = c.order.borrow().len();
        assert!(arranged >= 1, "the item's visual is arranged");
        view.state_mut().natives.clear();
        let _ = surface.take_damage();
        assert!(!surface.has_damage());
        surface.note_host_closed();
        assert!(surface.composition().is_none());
        assert_eq!(
            c.order.borrow().len(),
            arranged,
            "layers stay until the next frame takes them out"
        );
        assert!(surface.has_damage(), "a whole frame is queued");
        // The hidden window's frame can sit in target/present retry
        // after the release; pump so its retry timer fires.
        assert!(
            surface.paint_until(|| c.order.borrow().is_empty()),
            "the next frame took them out"
        );
        app.stop();
        // SAFETY: the test's own window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }
}
