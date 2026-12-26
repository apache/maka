//! A layer tree for tests that look at animations.
//!
//! Core Animation drops the animations of a layer that is in no tree when
//! any thread commits a transaction, and each of libtest's threads commits
//! what it changed as it ends. Apps have no such threads: UIKit runs on the
//! main one. A renderer's tree keeps them without a window.

use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
use objc2_metal::{MTLCreateSystemDefaultDevice, MTLDevice, MTLPixelFormat, MTLTextureDescriptor};
use objc2_quartz_core::{CALayer, CATransaction};

/// Holds the layers given to it in the tree of an offscreen renderer.
pub(crate) struct TestTree {
    root: Retained<CALayer>,
    /// Keeps the tree.
    _renderer: Retained<AnyObject>,
}

impl TestTree {
    pub(crate) fn new() -> Self {
        let device = MTLCreateSystemDefaultDevice().expect("a Metal device");
        // SAFETY: a valid format and size.
        let texture = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                1,
                1,
                false,
            )
        };
        let texture = device
            .newTextureWithDescriptor(&texture)
            .expect("a texture");
        // SAFETY: the class's constructor takes a texture and no options.
        let renderer: Retained<AnyObject> = unsafe {
            msg_send![
                class!(CARenderer),
                rendererWithMTLTexture: &*texture,
                options: std::ptr::null::<AnyObject>(),
            ]
        };
        let root = CALayer::new();
        // SAFETY: the renderer's `layer` property takes a layer.
        let () = unsafe { msg_send![&*renderer, setLayer: &*root] };
        Self {
            root,
            _renderer: renderer,
        }
    }

    /// Puts `layer` in the tree. Its animations stay from here on, while
    /// they last: give them a duration no busy machine gets through.
    pub(crate) fn hold(&self, layer: &CALayer) {
        self.root.addSublayer(layer);
        CATransaction::flush();
    }
}
