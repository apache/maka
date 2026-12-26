//! Pictures of layer trees (`renderInContext:`) for the macOS and iOS
//! backends: what shaders read, what shared elements and pages leaving a
//! stack move as.

use objc2::{ClassType, rc::Retained};
use objc2_core_graphics::CGContext;
use objc2_foundation::NSString;
use objc2_quartz_core::{CALayer, CAShapeLayer, CATransaction};

/// The `compositingFilter` names of the operators that clear what is
/// around the layer too: outside a source, `source in` and the like leave
/// nothing of the destination.
const CLEARS_AROUND: [&str; 6] = [
    "destIn",
    "sourceIn",
    "sourceOut",
    "destAtop",
    "copy",
    "clear",
];

/// Draws `layer`'s tree into `context`, as `renderInContext:` does, but
/// for the sublayers composited by an operator that clears what is around
/// them ([`CLEARS_AROUND`]) and the shadows it would blur but not draw
/// ([`casts_unseen`]).
///
/// On screen a layer that clears around it only cuts the group it is in. `renderInContext:`
/// makes no group of it: it applies the operator to the whole context, so
/// one of them erases all that was drawn before it. The system's tinted
/// Liquid Glass has one (`destIn`, the shape its tint is cut to), as may
/// any system view, and a picture draws none of the glass around it
/// anyway. The layers left out are hidden only while it draws.
pub fn render(layer: &CALayer, context: &CGContext) {
    // `renderInContext:` lays the tree out as it draws, and glass adds its
    // layers then: laid out first, so that they are found.
    layer.layoutIfNeeded();
    let mut left_out = Vec::new();
    leave_out(layer, &mut left_out);
    if left_out.is_empty() {
        layer.renderInContext(context);
        return;
    }
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    left_out.iter().for_each(|l| l.setHidden(true));
    layer.renderInContext(context);
    left_out.iter().for_each(|l| l.setHidden(false));
    CATransaction::commit();
}

/// The shown layers under `layer` that a picture leaves out, into `out`.
/// Hidden trees draw nothing, so they are not looked through.
fn leave_out(layer: &CALayer, out: &mut Vec<Retained<CALayer>>) {
    // SAFETY: a getter; the sublayers are retained while looked at.
    let Some(sublayers) = (unsafe { layer.sublayers() }) else {
        return;
    };
    for sublayer in sublayers.iter() {
        if sublayer.isHidden() {
            continue;
        }
        if clears_around(&sublayer) || casts_unseen(&sublayer) {
            out.push(sublayer);
        } else {
            leave_out(&sublayer, out);
        }
    }
}

fn clears_around(layer: &CALayer) -> bool {
    layer
        .compositingFilter()
        .and_then(|filter| filter.downcast::<NSString>().ok())
        .is_some_and(|name| {
            let name = name.to_string();
            CLEARS_AROUND.contains(&name.as_str())
        })
}

/// Whether `layer` is a shadow alone, cast by its `shadowPath`, as the iOS
/// backend's `boxShadow` layers are. `renderInContext:` ignores the path and
/// casts the shadow of what the layer draws: nothing, so no pixel changes,
/// but it blurs a layer's worth of them on every picture all the same.
pub(crate) fn casts_unseen(layer: &CALayer) -> bool {
    layer.shadowOpacity() > 0.0
        && layer.shadowPath().is_some()
        // Other classes (text, gradients) draw by themselves, a delegate may.
        && (layer.class() == CALayer::class()
            || layer
                .downcast_ref::<CAShapeLayer>()
                .is_some_and(|shape| shape.path().is_none()))
        && layer.delegate().is_none()
        && layer.backgroundColor().is_none()
        && layer.borderWidth() <= 0.0
        // SAFETY: getters.
        && unsafe { layer.contents().is_none() && layer.sublayers().is_none_or(|s| s.is_empty()) }
}

#[cfg(test)]
mod tests {
    use objc2::{ClassType, define_class, msg_send};
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGBitmapContextGetData, CGColor, CGColorSpace, CGImageAlphaInfo,
        CGImageByteOrderInfo, CGPath, kCGColorSpaceSRGB,
    };

    use super::*;

    const RED: [u8; 4] = [255, 0, 0, 255];

    define_class!(
        /// Adds a layer that clears around it as it lays out, as glass does.
        // SAFETY: CALayer can be subclassed; there are no ivars or `Drop`.
        #[unsafe(super(CALayer))]
        #[name = "NshTestLateCutLayer"]
        struct LateCut;

        impl LateCut {
            #[unsafe(method(layoutSublayers))]
            fn layout_sublayers(&self) {
                // SAFETY: a getter.
                if unsafe { self.sublayers() }.is_none_or(|l| l.is_empty()) {
                    self.addSublayer(&cut("destIn"));
                }
            }
        }
    );

    /// A layer of 4 × 4 composited by `filter`, which draws nothing.
    fn cut(filter: &str) -> Retained<CALayer> {
        let cut = layer(0.0, 4.0, false);
        // SAFETY: Core Animation takes filter names (strings) here.
        unsafe { cut.setCompositingFilter(Some(NSString::from_str(filter).as_ref())) };
        cut
    }

    fn layer(x: f64, side: f64, red: bool) -> Retained<CALayer> {
        let layer = CALayer::new();
        layer.setFrame(CGRect::new(CGPoint::new(x, 0.0), CGSize::new(side, side)));
        if red {
            layer.setBackgroundColor(Some(&CGColor::new_srgb(1.0, 0.0, 0.0, 1.0)));
        }
        layer
    }

    /// A red page of 8 × 8 with a group holding a [`cut`] of `filter`.
    fn page(filter: &str) -> (Retained<CALayer>, Retained<CALayer>) {
        let (root, group, cut) = (layer(0.0, 8.0, true), layer(4.0, 4.0, false), cut(filter));
        group.addSublayer(&cut);
        root.addSublayer(&group);
        (root, cut)
    }

    /// The pixels `draw` leaves in an 8 × 8 context.
    fn pixels(draw: impl FnOnce(&CGContext)) -> Vec<[u8; 4]> {
        // SAFETY: an 8 × 8 RGBA context CoreGraphics allocates, read while
        // it lives.
        unsafe {
            let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB)).unwrap();
            let context = CGBitmapContextCreate(
                std::ptr::null_mut(),
                8,
                8,
                8,
                32,
                Some(&space),
                CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
            )
            .unwrap();
            draw(&context);
            let data = CGBitmapContextGetData(Some(&context)).cast::<[u8; 4]>();
            std::slice::from_raw_parts(data, 64).to_vec()
        }
    }

    #[test]
    fn a_layer_that_clears_around_it_leaves_the_rest_of_the_picture() {
        for filter in CLEARS_AROUND {
            let (root, cut) = page(filter);
            // Why it is left out: Core Animation erases the whole picture.
            let plain = pixels(|cx| root.renderInContext(cx));
            assert!(plain.iter().all(|&p| p == [0; 4]), "{filter}");
            let picture = pixels(|cx| render(&root, cx));
            assert!(picture.iter().all(|&p| p == RED), "{filter}");
            assert!(!cut.isHidden(), "{filter}: shown again");
        }
    }

    #[test]
    fn a_layer_that_layout_adds_is_left_out_too() {
        let root = layer(0.0, 8.0, true);
        // SAFETY: CALayer's plain initializer.
        let glass: Retained<LateCut> = unsafe { msg_send![LateCut::class(), new] };
        root.addSublayer(&glass);
        glass.setNeedsLayout();
        let picture = pixels(|cx| render(&root, cx));
        // SAFETY: a getter.
        assert!(unsafe { glass.sublayers() }.is_some_and(|l| l.len() == 1));
        assert!(picture.iter().all(|&p| p == RED));
    }

    #[test]
    fn other_blends_and_hidden_layers_stay_as_they_are() {
        for filter in ["multiplyBlendMode", "plusL", "destOut"] {
            let (root, _) = page(filter);
            assert!(!clears_around(&root));
            let mut out = Vec::new();
            leave_out(&root, &mut out);
            assert!(out.is_empty(), "{filter}");
        }
        let (root, cut) = page("destIn");
        cut.setHidden(true);
        let picture = pixels(|cx| render(&root, cx));
        assert!(picture.iter().all(|&p| p == RED));
        assert!(cut.isHidden(), "one hidden before stays hidden");
    }

    /// A red page with a black shadow cast by a path from a layer that `set`
    /// may give something to draw.
    fn shadowed(
        shadow: Retained<CALayer>,
        set: impl FnOnce(&CALayer),
    ) -> (Retained<CALayer>, Retained<CALayer>) {
        let root = layer(0.0, 8.0, true);
        shadow.setFrame(CGRect::new(CGPoint::new(2.0, 2.0), CGSize::new(3.0, 3.0)));
        // SAFETY: no transform.
        let path = unsafe { CGPath::with_rect(shadow.bounds(), std::ptr::null()) };
        shadow.setShadowPath(Some(&path));
        shadow.setShadowColor(Some(&CGColor::new_srgb(0.0, 0.0, 0.0, 1.0)));
        shadow.setShadowOpacity(1.0);
        shadow.setShadowRadius(1.0);
        shadow.setShadowOffset(CGSize::new(2.0, 2.0));
        set(&shadow);
        root.addSublayer(&shadow);
        (root, shadow)
    }

    #[test]
    fn a_shadow_alone_is_left_out_and_changes_no_pixel() {
        for shadow in [CALayer::new(), Retained::into_super(CAShapeLayer::new())] {
            let (root, shadow) = shadowed(shadow, |_| ());
            let mut out = Vec::new();
            leave_out(&root, &mut out);
            assert_eq!(out.len(), 1);
            let plain = pixels(|cx| root.renderInContext(cx));
            assert!(plain.iter().all(|&p| p == RED), "not drawn anyway");
            assert!(pixels(|cx| render(&root, cx)) == plain);
            assert!(!shadow.isHidden(), "shown again");
        }
    }

    #[test]
    fn a_layer_that_draws_keeps_its_shadow() {
        // In red as the page: only the shadow is darker.
        let red = CGColor::new_srgb(1.0, 0.0, 0.0, 1.0);
        let filled = shadowed(CALayer::new(), |l| l.setBackgroundColor(Some(&red)));
        let bordered = shadowed(CALayer::new(), |l| {
            l.setBorderWidth(1.0);
            l.setBorderColor(Some(&red));
        });
        let parent = shadowed(CALayer::new(), |l| l.addSublayer(&layer(0.0, 3.0, true)));
        let shape = CAShapeLayer::new();
        // SAFETY: no transform.
        let path = unsafe {
            CGPath::with_rect(
                CGRect::new(CGPoint::ZERO, CGSize::new(3.0, 3.0)),
                std::ptr::null(),
            )
        };
        shape.setPath(Some(&path));
        shape.setFillColor(Some(&red));
        let shape = shadowed(Retained::into_super(shape), |_| ());
        for (root, _) in [filled, bordered, parent, shape] {
            let mut out = Vec::new();
            leave_out(&root, &mut out);
            assert!(out.is_empty());
            let picture = pixels(|cx| render(&root, cx));
            assert!(picture.iter().any(|p| p[0] < 250), "its shadow shows");
        }
    }

    #[test]
    fn a_layer_that_may_draw_by_itself_is_not_a_shadow_alone() {
        let gradient = Retained::into_super(objc2_quartz_core::CAGradientLayer::new());
        let (_, gradient) = shadowed(gradient, |_| ());
        assert!(!casts_unseen(&gradient));
        let (_, image) = shadowed(CALayer::new(), |_| ());
        assert!(casts_unseen(&image));
        // SAFETY: any object is taken as contents; it is only looked for.
        unsafe { image.setContents(Some(NSString::from_str("image").as_ref())) };
        assert!(!casts_unseen(&image));
    }
}
