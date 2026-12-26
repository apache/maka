/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

//! In-process native view capture, shared by terminal and development hosts.
use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSBitmapFormat, NSBitmapImageFileType, NSBitmapImageRep,
    NSBitmapImageRepPropertyKey, NSColorSpace, NSDeviceRGBColorSpace, NSView, NSWindow,
    NSWindowStyleMask,
};
use objc2_foundation::{NSDate, NSDictionary, NSPoint, NSRect, NSRunLoop, NSSize};

use nsh_engine::App;

use crate::{AppOptions, AppView};

pub(crate) fn bitmap(
    window: &NSWindow,
    pixels: Option<(u32, u32)>,
) -> Result<Retained<NSBitmapImageRep>, String> {
    let view = window.contentView().ok_or("the window has no content")?;
    view.layoutSubtreeIfNeeded();
    if let Some(layer) = view.layer() {
        crate::surface::quiet(|| order_by_z(&layer));
    }
    let bounds = view.bounds();
    let rep = if let Some((width, height)) = pixels {
        // SAFETY: AppKit owns the interleaved premultiplied RGBA allocation; no external
        // planes are supplied, dimensions were bounded by FrameClock, and the color space
        // is retagged to sRGB before CoreGraphics creates its bitmap context.
        let rep = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(), std::ptr::null_mut(), width as isize, height as isize,
                8, 4, true, false, NSDeviceRGBColorSpace, NSBitmapFormat::empty(),
                width as isize * 4, 32)
        };
        let rep = rep.ok_or("cannot allocate native RGBA bitmap")?;
        let rep = rep
            .bitmapImageRepByRetaggingWithColorSpace(&NSColorSpace::sRGBColorSpace())
            .ok_or("cannot tag native RGBA bitmap as sRGB")?;
        rep.setSize(NSSize::new(bounds.size.width, bounds.size.height));
        rep
    } else {
        view.bitmapImageRepForCachingDisplayInRect(bounds)
            .ok_or("cannot make a bitmap of the window")?
    };
    let hidden = crate::shader::hide_masked(window);
    view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
    hidden.iter().for_each(|view| view.setHidden(false));
    Ok(rep)
}

#[cfg(feature = "terminal")]
pub(crate) struct TerminalCapture {
    backend: TerminalBackend,
    accumulator: nsh_terminal::FrameAccumulator,
}

#[cfg(feature = "terminal")]
enum TerminalBackend {
    Uninit,
    Metal(MetalCapture),
    Software(SoftwareCapture),
}

#[cfg(feature = "terminal")]
struct MetalCapture {
    // Drop renderer before its backing texture, queue, and device.
    renderer: Retained<objc2_quartz_core::CARenderer>,
    host_layer: Retained<objc2_quartz_core::CALayer>,
    texture: Retained<objc2::runtime::ProtocolObject<dyn objc2_metal::MTLTexture>>,
    queue: Retained<objc2::runtime::ProtocolObject<dyn objc2_metal::MTLCommandQueue>>,
    device: Retained<objc2::runtime::ProtocolObject<dyn objc2_metal::MTLDevice>>,
    attached_root: Retained<objc2_quartz_core::CALayer>,
    width: u32,
    height: u32,
    scale: f32,
    scratch: Vec<u8>,
}

#[cfg(feature = "terminal")]
impl Drop for MetalCapture {
    fn drop(&mut self) {
        crate::surface::quiet(|| {
            self.renderer.setLayer(None);
            self.attached_root.removeFromSuperlayer();
        });
    }
}

#[cfg(feature = "terminal")]
struct SoftwareCapture {
    rep: Retained<NSBitmapImageRep>,
    width: u32,
    height: u32,
}

#[cfg(feature = "terminal")]
impl TerminalCapture {
    pub(crate) fn new() -> Self {
        Self {
            backend: TerminalBackend::Uninit,
            accumulator: nsh_terminal::FrameAccumulator::new(),
        }
    }

    pub(crate) fn invalidate(&mut self) {
        self.accumulator.invalidate();
    }

    pub(crate) fn capture(
        &mut self,
        window: &NSWindow,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Result<Option<(nsh_terminal::PixelBuffer, nsh_terminal::FrameDamage, bool)>, String> {
        let view = window.contentView().ok_or("the window has no content")?;
        view.layoutSubtreeIfNeeded();
        view.displayIfNeeded();

        if matches!(self.backend, TerminalBackend::Uninit) {
            self.accumulator.resize(width, height);
            if let Some(root_layer) = view.layer()
                && let Some(metal) = MetalCapture::new(&root_layer, width, height, scale)
            {
                self.backend = TerminalBackend::Metal(metal);
            } else {
                let rep = alloc_srgb_rep(&view, width, height)?;
                self.backend = TerminalBackend::Software(SoftwareCapture { rep, width, height });
            }
        }

        match &mut self.backend {
            TerminalBackend::Metal(metal) => {
                let root_layer = view.layer().ok_or("the content view has no layer")?;
                let resized = metal.ensure_ready(&root_layer, width, height, scale)?;
                if resized {
                    self.accumulator.invalidate();
                    self.accumulator.resize(width, height);
                }
                let hidden = crate::shader::hide_masked(window);
                let dirty_region = metal.render_and_read(&self.accumulator, width, height);
                hidden.iter().for_each(|v| v.setHidden(false));
                let Some(region) = dirty_region? else {
                    return Ok(None);
                };
                let stride = region.width as usize * 4;
                let top_down = nsh_terminal::PixelRect::new(
                    region.x,
                    height - region.bottom(),
                    region.width,
                    region.height,
                );
                Ok(self
                    .accumulator
                    .commit_bgra_premul_flipped(top_down, &metal.scratch, stride))
            }
            TerminalBackend::Software(sw) => {
                if sw.width != width || sw.height != height {
                    sw.rep = alloc_srgb_rep(&view, width, height)?;
                    sw.width = width;
                    sw.height = height;
                    self.accumulator.resize(width, height);
                }
                if let Some(layer) = view.layer() {
                    crate::surface::quiet(|| order_by_z(&layer));
                }
                let bounds = view.bounds();
                sw.rep
                    .setSize(NSSize::new(bounds.size.width, bounds.size.height));
                let hidden = crate::shader::hide_masked(window);
                view.cacheDisplayInRect_toBitmapImageRep(bounds, &sw.rep);
                hidden.iter().for_each(|v| v.setHidden(false));
                let row_bytes = width as usize * 4;
                let stride = sw.rep.bytesPerRow().max(0) as usize;
                if stride < row_bytes {
                    return Err("native bitmap row stride is smaller than width".into());
                }
                // SAFETY: the retained bitmap owns stride * height premultiplied RGBA bytes
                // and AppKit drawing has completed on the main thread.
                let src = unsafe {
                    let data = sw.rep.bitmapData();
                    if data.is_null() {
                        return Err("native bitmap has no pixel storage".into());
                    }
                    std::slice::from_raw_parts(data, stride * height as usize)
                };
                let full = nsh_terminal::PixelRect::new(0, 0, width, height);
                Ok(self.accumulator.commit_rgba_premul(full, src, stride))
            }
            TerminalBackend::Uninit => unreachable!(),
        }
    }
}

#[cfg(feature = "terminal")]
fn alloc_srgb_rep(
    view: &objc2_app_kit::NSView,
    width: u32,
    height: u32,
) -> Result<Retained<NSBitmapImageRep>, String> {
    let bounds = view.bounds();
    // SAFETY: AppKit owns the interleaved premultiplied RGBA allocation; dimensions were
    // bounded by FrameClock, and the color space is retagged to sRGB before drawing.
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            width as isize,
            height as isize,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            NSBitmapFormat::empty(),
            width as isize * 4,
            32,
        )
    }
    .ok_or("cannot allocate native RGBA bitmap")?;
    let rep = rep
        .bitmapImageRepByRetaggingWithColorSpace(&NSColorSpace::sRGBColorSpace())
        .ok_or("cannot tag native RGBA bitmap as sRGB")?;
    rep.setSize(NSSize::new(bounds.size.width, bounds.size.height));
    Ok(rep)
}

#[cfg(feature = "terminal")]
impl MetalCapture {
    fn new(
        root_layer: &objc2_quartz_core::CALayer,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Option<Self> {
        use objc2::Message;
        use objc2::runtime::AnyObject;
        use objc2_core_foundation::{CGPoint, CGRect, CGSize};
        use objc2_core_graphics::{CGColorSpace, kCGColorSpaceSRGB};
        use objc2_foundation::{NSDictionary, NSString};
        use objc2_metal::{MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice, MTLGPUFamily};
        use objc2_quartz_core::{
            CALayer, CARenderer, CATransform3D, kCARendererColorSpace, kCARendererMetalCommandQueue,
        };

        let device = MTLCreateSystemDefaultDevice()?;
        // MTLStorageModeShared 2D textures are only supported on Apple GPU
        // families (Intel/AMD Macs require Managed); fall back to SoftwareCapture.
        if !device.supportsFamily(MTLGPUFamily::Apple1) {
            return None;
        }
        let queue = device.newCommandQueue()?;
        let texture = Self::make_texture(&device, width, height)?;
        let cs = unsafe { CGColorSpace::with_name(Some(kCGColorSpaceSRGB)) }?;

        // SAFETY: CGColorSpaceRef is toll-free bridged to an Objective-C object for Core Animation options,
        // and queue is a live MTLCommandQueue retained alongside the renderer.
        let options: Retained<NSDictionary<NSString, AnyObject>> = unsafe {
            let cs_ptr = objc2_core_foundation::CFRetained::as_ptr(&cs)
                .as_ptr()
                .cast::<AnyObject>();
            let q_ptr = (&*queue as *const objc2::runtime::ProtocolObject<dyn MTLCommandQueue>)
                .cast::<AnyObject>();
            let keys: [&NSString; 2] = [kCARendererColorSpace, kCARendererMetalCommandQueue];
            let vals: [&AnyObject; 2] = [&*cs_ptr, &*q_ptr];
            NSDictionary::from_slices(&keys, &vals)
        };
        // SAFETY: NSDictionary<NSString, AnyObject> is layout-identical to untyped NSDictionary;
        // texture and queue are kept alive in Self for the renderer's full lifetime.
        let renderer = unsafe {
            let dict =
                &*((&*options) as *const NSDictionary<NSString, AnyObject> as *const NSDictionary);
            CARenderer::rendererWithMTLTexture_options(&texture, Some(dict))
        };

        // Commit AppKit’s pending layer updates before detaching the tree from its window.
        objc2_quartz_core::CATransaction::flush();
        let host_layer = CALayer::layer();
        crate::surface::quiet(|| {
            // CARenderer requires a root layer detached from NSWindow's CAContext.
            // Keep geometryFlipped=false (matching NSThemeFrame's layer) so child layers
            // preserve their exact contentsAreFlipped() orientation; readback flips rows.
            root_layer.removeFromSuperlayer();
            host_layer.setFrame(CGRect::new(
                CGPoint::ZERO,
                CGSize::new(width as f64, height as f64),
            ));
            root_layer.setAnchorPoint(CGPoint::ZERO);
            root_layer.setPosition(CGPoint::ZERO);
            root_layer.setTransform(CATransform3D::new_scale(scale as f64, scale as f64, 1.0));
            host_layer.addSublayer(root_layer);
        });
        renderer.setBounds(CGRect::new(
            CGPoint::ZERO,
            CGSize::new(width as f64, height as f64),
        ));
        renderer.setLayer(Some(&host_layer));

        Some(Self {
            device,
            queue,
            texture,
            renderer,
            host_layer,
            attached_root: root_layer.retain(),
            width,
            height,
            scale,
            scratch: Vec::new(),
        })
    }

    fn make_texture(
        device: &objc2::runtime::ProtocolObject<dyn objc2_metal::MTLDevice>,
        width: u32,
        height: u32,
    ) -> Option<Retained<objc2::runtime::ProtocolObject<dyn objc2_metal::MTLTexture>>> {
        use objc2_metal::{
            MTLDevice, MTLPixelFormat, MTLStorageMode, MTLTextureDescriptor, MTLTextureUsage,
        };
        // SAFETY: width and height are nonzero and bounded by FrameClock.
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                width as usize,
                height as usize,
                false,
            )
        };
        desc.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
        desc.setStorageMode(MTLStorageMode::Shared);
        device.newTextureWithDescriptor(&desc)
    }

    fn ensure_ready(
        &mut self,
        root_layer: &objc2_quartz_core::CALayer,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Result<bool, String> {
        use objc2::Message;
        use objc2_core_foundation::{CGPoint, CGRect, CGSize};
        use objc2_quartz_core::CATransform3D;

        let reattach = !std::ptr::eq(&*self.attached_root, root_layer)
            || root_layer
                .superlayer()
                .is_none_or(|sup| !std::ptr::eq(&*sup, &*self.host_layer));
        let resized = self.width != width || self.height != height || self.scale != scale;

        if resized {
            let texture = Self::make_texture(&self.device, width, height)
                .ok_or("cannot allocate Metal terminal texture")?;
            // SAFETY: new texture is stored in self.texture for the renderer's lifetime.
            unsafe {
                self.renderer.setDestination(&texture);
            }
            self.texture = texture;
            self.width = width;
            self.height = height;
            self.scale = scale;
            self.renderer.setBounds(CGRect::new(
                CGPoint::ZERO,
                CGSize::new(width as f64, height as f64),
            ));
        }

        if reattach || resized {
            crate::surface::quiet(|| {
                if reattach {
                    self.attached_root.removeFromSuperlayer();
                    root_layer.removeFromSuperlayer();
                    self.host_layer.addSublayer(root_layer);
                    self.attached_root = root_layer.retain();
                }
                self.host_layer.setFrame(CGRect::new(
                    CGPoint::ZERO,
                    CGSize::new(width as f64, height as f64),
                ));
                root_layer.setAnchorPoint(CGPoint::ZERO);
                root_layer.setPosition(CGPoint::ZERO);
                root_layer.setTransform(CATransform3D::new_scale(scale as f64, scale as f64, 1.0));
            });
        }
        Ok(resized || reattach)
    }

    fn render_and_read(
        &mut self,
        accumulator: &nsh_terminal::FrameAccumulator,
        width: u32,
        height: u32,
    ) -> Result<Option<nsh_terminal::PixelRect>, String> {
        use objc2_metal::{
            MTLCommandBuffer, MTLCommandQueue, MTLOrigin, MTLRegion, MTLSize, MTLTexture,
        };
        use objc2_quartz_core::{CACurrentMediaTime, CATransaction};
        use std::ptr::NonNull;

        CATransaction::flush();
        let force_full = !accumulator.has_frame();
        // SAFETY: NULL CVTimeStamp is documented by Apple for immediate offscreen rendering.
        unsafe {
            self.renderer
                .beginFrameAtTime_timeStamp(CACurrentMediaTime(), std::ptr::null_mut());
        }
        let region = if force_full {
            self.renderer.addUpdateRect(self.renderer.bounds());
            nsh_terminal::PixelRect::new(0, 0, width, height)
        } else {
            let ub = self.renderer.updateBounds();
            if !ub.origin.x.is_finite()
                || !ub.origin.y.is_finite()
                || !ub.size.width.is_finite()
                || !ub.size.height.is_finite()
                || ub.size.width <= 0.0
                || ub.size.height <= 0.0
            {
                self.renderer.endFrame();
                return Ok(None);
            }
            let x0 = (ub.origin.x.floor() - 1.0).max(0.0) as u32;
            let y0 = (ub.origin.y.floor() - 1.0).max(0.0) as u32;
            let x1 = ((ub.origin.x + ub.size.width).ceil() + 1.0).clamp(0.0, width as f64) as u32;
            let y1 = ((ub.origin.y + ub.size.height).ceil() + 1.0).clamp(0.0, height as f64) as u32;
            let Some(rect) =
                nsh_terminal::PixelRect::new(x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0))
                    .clamped(width, height)
            else {
                self.renderer.endFrame();
                return Ok(None);
            };
            rect
        };
        self.renderer.render();
        self.renderer.endFrame();

        let cb = self
            .queue
            .commandBuffer()
            .ok_or("cannot allocate Metal sync command buffer")?;
        cb.commit();
        cb.waitUntilCompleted();

        let byte_len = region.width as usize * region.height as usize * 4;
        self.scratch.resize(byte_len, 0);
        let mtl_region = MTLRegion {
            origin: MTLOrigin {
                x: region.x as usize,
                y: region.y as usize,
                z: 0,
            },
            size: MTLSize {
                width: region.width as usize,
                height: region.height as usize,
                depth: 1,
            },
        };
        // SAFETY: scratch has exact byte_len for region, GPU work has completed via waitUntilCompleted,
        // and the texture uses MTLStorageModeShared.
        unsafe {
            self.texture.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::new(self.scratch.as_mut_ptr().cast()).unwrap(),
                region.width as usize * 4,
                mtl_region,
                0,
            );
        }
        Ok(Some(region))
    }
}

/// Orders the sublayers of `layer` and its sublayers by their `zPosition`
/// (keeping their order where it is equal), as Core Animation composites
/// them: `cacheDisplayInRect:` draws sublayers in their order and ignores
/// `zPosition`, so a decoration added before a layer it is above (a
/// border's stroke before a gradient) would look covered in the shot. The
/// window looks the same either way.
pub(crate) fn order_by_z(layer: &objc2_quartz_core::CALayer) {
    // SAFETY: the main thread reads the layer tree, which nothing else
    // changes meanwhile.
    let Some(sublayers) = (unsafe { layer.sublayers() }) else {
        return;
    };
    let layers: Vec<Retained<objc2_quartz_core::CALayer>> = sublayers.to_vec();
    let sorted = layers
        .windows(2)
        .all(|w| w[0].zPosition() <= w[1].zPosition());
    if !sorted {
        let mut by_z = layers.clone();
        by_z.sort_by(|a, b| a.zPosition().total_cmp(&b.zPosition()));
        for (i, l) in by_z.iter().enumerate() {
            layer.insertSublayer_atIndex(l, i as u32);
        }
    }
    for l in &layers {
        order_by_z(l);
    }
}

/// Encodes an [`NSBitmapImageRep`] as PNG bytes.
pub(crate) fn png(rep: &NSBitmapImageRep) -> Result<Vec<u8>, String> {
    let properties = NSDictionary::<NSBitmapImageRepPropertyKey, AnyObject>::new();
    // SAFETY: an empty property dictionary is valid for PNG encoding.
    let data =
        unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties) };
    Ok(data.ok_or("cannot encode the picture")?.to_vec())
}

/// An [`AppView`] hosted in a borderless `NSWindow` that is never ordered on
/// screen, for in-process offscreen bitmap and PNG capture without popping a
/// window over foreground apps or intercepting input.
///
/// The backing window is attached solely so AppKit and `NshView` treat the
/// subtree as mounted in a window and inherit the display's backing scale;
/// dropping `OffscreenSurface` stops the engine and closes the window.
pub struct OffscreenSurface {
    view: Rc<AppView>,
    window: Retained<NSWindow>,
}

impl OffscreenSurface {
    /// Creates an offscreen surface on the main thread without activating the
    /// application or ordering any window onto the screen.
    pub fn new(mtm: MainThreadMarker, options: AppOptions) -> Self {
        let _app = NSApplication::sharedApplication(mtm);
        let width = options.size.0.max(1) as f64;
        let height = options.size.1.max(1) as f64;
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height));
        // SAFETY: borderless buffered window created on the main thread and
        // owned until `Drop` closes it.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                frame,
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: Rust ownership releases the window rather than AppKit's close
        // autorelease.
        unsafe { window.setReleasedWhenClosed(false) };
        window.setHasShadow(false);
        window.setIgnoresMouseEvents(true);
        let view = AppView::new(mtm, options);
        window.setContentView(Some(&view.view()));
        Self { view, window }
    }

    /// Loads an app source into the underlying [`AppView`].
    pub fn load(&self, app: impl Into<App>) {
        self.view.load(app.into());
    }

    /// The underlying [`AppView`].
    pub fn app(&self) -> &Rc<AppView> {
        &self.view
    }

    /// The root `NSView` hosted in the offscreen window.
    pub fn view(&self) -> Retained<NSView> {
        self.view.view()
    }

    /// The never-ordered-on-screen backing `NSWindow`.
    pub fn window(&self) -> &NSWindow {
        &self.window
    }

    /// Runs the current main `NSRunLoop` in short slices for `duration` so
    /// pending engine commits and layout passes settle.
    pub fn pump(&self, duration: Duration) {
        let deadline = Instant::now() + duration;
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let step = remaining.min(Duration::from_millis(20));
            let until = NSDate::dateWithTimeIntervalSinceNow(step.as_secs_f64());
            NSRunLoop::currentRunLoop().runUntilDate(&until);
        }
    }

    /// Pumps the main `NSRunLoop` until `ready` returns `true` for the root
    /// view or `timeout` elapses, returning whether `ready` succeeded.
    pub fn wait_until(&self, timeout: Duration, mut ready: impl FnMut(&NSView) -> bool) -> bool {
        let root = self.view.view();
        let deadline = Instant::now() + timeout;
        while !ready(&root) {
            if Instant::now() >= deadline {
                return false;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let step = remaining.min(Duration::from_millis(20));
            let until = NSDate::dateWithTimeIntervalSinceNow(step.as_secs_f64());
            NSRunLoop::currentRunLoop().runUntilDate(&until);
        }
        true
    }

    /// Captures the surface in process into an [`NSBitmapImageRep`].
    ///
    /// Pass `scale = None` to use the display's native backing scale, or
    /// `Some(scale)` (for example `Some(2.0)`) for an explicit pixel density.
    pub fn capture_bitmap(&self, scale: Option<f32>) -> Result<Retained<NSBitmapImageRep>, String> {
        let pixels = match scale {
            None => None,
            Some(scale) if scale.is_finite() && scale > 0.0 => {
                let bounds = self.view.view().bounds();
                let width = (bounds.size.width * f64::from(scale)).round().max(1.0) as u32;
                let height = (bounds.size.height * f64::from(scale)).round().max(1.0) as u32;
                Some((width, height))
            }
            Some(_) => return Err("capture scale must be finite and positive".into()),
        };
        bitmap(&self.window, pixels)
    }

    /// Captures the surface in process and encodes it as PNG bytes.
    pub fn capture_png(&self, scale: Option<f32>) -> Result<Vec<u8>, String> {
        let rep = self.capture_bitmap(scale)?;
        png(&rep)
    }
}

impl Drop for OffscreenSurface {
    fn drop(&mut self) {
        self.view.stop();
        self.window.close();
    }
}
