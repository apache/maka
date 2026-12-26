//! Zoomable scroll views (`maximumZoomScale` above `minimumZoomScale`): the
//! children live in a [`ZoomView`] filling the content, which UIKit scales
//! (`viewForZoomingInScrollView:`). Its bounds stay the unzoomed content
//! size, so the core's frames of the children stay valid.

use nsh_core::NodeId;
use objc2::{ClassType, MainThreadMarker, MainThreadOnly, define_class, rc::Retained};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{NSObject, NSObjectProtocol};
use objc2_ui_kit::{UIResponder, UIScrollView, UIView};

define_class!(
    /// The zoomed content of a scroll view.
    #[unsafe(super(UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "NshZoomView"]
    pub(crate) struct ZoomView;
);

/// The zoom view of `scroll`, if it zooms.
pub(crate) fn zoom_view(scroll: &UIScrollView) -> Option<Retained<UIView>> {
    scroll
        .subviews()
        .iter()
        .find(|v| v.isKindOfClass(ZoomView::class()))
}

/// Gives `scroll` a zoom view (moving its node children into it) or takes
/// it away (moving them back, unzoomed). Returns the zoom view.
pub(crate) fn set_zoomable(
    scroll: &UIScrollView,
    on: bool,
    mtm: MainThreadMarker,
) -> Option<Retained<UIView>> {
    match (on, zoom_view(scroll)) {
        (true, None) => {
            // SAFETY: a plain view initializer.
            let zoom: Retained<UIView> =
                Retained::into_super(unsafe { objc2::msg_send![ZoomView::alloc(mtm), init] });
            let size = scroll.contentSize();
            zoom.setFrame(CGRect::new(CGPoint::ZERO, size));
            // Node views only: UIKit's own subviews (indicators, the
            // refresh control) stay. Node views are tagged with their id.
            for child in scroll.subviews().iter().filter(|v| v.tag() > 0) {
                zoom.addSubview(&child);
            }
            scroll.insertSubview_atIndex(&zoom, 0);
            Some(zoom)
        }
        (false, Some(zoom)) => {
            scroll.setZoomScale(1.0);
            let size = zoom.bounds().size;
            for child in zoom.subviews().iter() {
                scroll.insertSubview_belowSubview(&child, &zoom);
            }
            zoom.removeFromSuperview();
            scroll.setContentSize(size);
            None
        }
        (_, zoom) => zoom,
    }
}

/// Lays the zoom view out for an unzoomed content size of `size` at the
/// current zoom scale; with `center`, content smaller than the viewport is
/// centered.
pub(crate) fn layout(scroll: &UIScrollView, zoom: &UIView, size: CGSize, center: bool) {
    let s = scroll.zoomScale();
    let scaled = CGSize::new(size.width * s, size.height * s);
    // Bounds and center, never the frame: the view has a (zoom) transform.
    zoom.setBounds(CGRect::new(CGPoint::ZERO, size));
    let viewport = scroll.bounds().size;
    let inset = scroll.adjustedContentInset();
    let free = |viewport: CGFloat, content: CGFloat| -> CGFloat {
        if center {
            (viewport - content).max(0.0)
        } else {
            0.0
        }
    };
    let dx = free(viewport.width - inset.left - inset.right, scaled.width);
    let dy = free(viewport.height - inset.top - inset.bottom, scaled.height);
    zoom.setCenter(CGPoint::new(
        (scaled.width + dx) / 2.0,
        (scaled.height + dy) / 2.0,
    ));
    scroll.setContentSize(scaled);
}

/// How long an animated [`zoom_to`] takes: about as long as UIKit's own
/// `zoomToRect:animated:`, whose zoom ended 0.32 s after the call (iOS
/// 26.5 simulator), so apps' zooms keep their pace.
const ZOOM_DURATION: f64 = 0.3;

/// Zooms `scroll` (zoom view `zoom`) to `scale` around the content point
/// `center` (unzoomed points), or around the middle of what is visible: the
/// point goes to the middle of the viewport as far as the zoomed content's
/// edges let it. Along an axis where the zoomed content fits the viewport,
/// the offset rests at the start, where [`layout`] centers the content.
/// UIKit's `zoomToRect` clamps the offset along such an axis to the
/// content's end less the viewport instead, a negative offset, which moved
/// centered content off its place by the centering margin again.
///
/// `ended` gets the scale once the zoom is over, at once or when the
/// animation ends: UIKit reports the end of a zoom
/// (`scrollViewDidEndZooming:withView:atScale:`) only after a pinch or its
/// own zoom animation, and a scale set directly is neither.
pub(crate) fn zoom_to(
    scroll: &UIScrollView,
    zoom: &UIView,
    scale: f32,
    center: Option<(f32, f32)>,
    animated: bool,
    ended: impl FnOnce(CGFloat) + 'static,
) {
    let scale = (scale as CGFloat).clamp(scroll.minimumZoomScale(), scroll.maximumZoomScale());
    let bounds = scroll.bounds();
    let (cx, cy) = match center {
        Some((x, y)) => (x as CGFloat, y as CGFloat),
        None => {
            // Through the zoom view's scale and its centering offset.
            let middle = CGPoint::new(
                bounds.origin.x + bounds.size.width / 2.0,
                bounds.origin.y + bounds.size.height / 2.0,
            );
            let p = zoom.convertPoint_fromView(middle, Some(scroll));
            (p.x, p.y)
        }
    };
    let content = zoom.bounds().size;
    let inset = scroll.adjustedContentInset();
    let offset =
        |c: CGFloat, content: CGFloat, viewport: CGFloat, lead: CGFloat, trail: CGFloat| {
            let start = -lead;
            let end = (content * scale + trail - viewport).max(start);
            (c * scale - viewport / 2.0).clamp(start, end)
        };
    let to = CGPoint::new(
        offset(
            cx,
            content.width,
            bounds.size.width,
            inset.left,
            inset.right,
        ),
        offset(
            cy,
            content.height,
            bounds.size.height,
            inset.top,
            inset.bottom,
        ),
    );
    let scroll: Retained<UIScrollView> = scroll.into();
    let mtm = scroll.mtm();
    // The scale first: zooming lays the zoom view out again (centering it)
    // and moves the offset, which then goes where it belongs.
    let apply = {
        let scroll = scroll.clone();
        move || {
            scroll.setZoomScale(scale);
            scroll.setContentOffset(to);
        }
    };
    if animated {
        let animations = block2::RcBlock::new(apply);
        // Also when cut short: the scale is set by then, and a pinch that
        // cut it reports its own end. Once, though a block is `Fn`.
        let ended = std::cell::Cell::new(Some(ended));
        let completion = block2::RcBlock::new(move |_finished: objc2::runtime::Bool| {
            if let Some(ended) = ended.take() {
                ended(scroll.zoomScale());
            }
        });
        UIView::animateWithDuration_animations_completion(
            ZOOM_DURATION,
            &animations,
            Some(&completion),
            mtm,
        );
    } else {
        apply();
        ended(scroll.zoomScale());
    }
}

/// The effective zoom of an image in the native view hierarchy. Avoid
/// launching expensive refinements while UIKit is still scaling its pixels.
pub(crate) fn image_zoom(view: &UIView) -> Option<CGFloat> {
    let mut zoom = 1.0;
    let mut parent = view.superview();
    while let Some(view) = parent {
        parent = view.superview();
        if view.isKindOfClass(ZoomView::class())
            && let Some(scroll) = parent
                .as_deref()
                .and_then(|v| v.downcast_ref::<UIScrollView>())
        {
            if scroll.isZooming() || scroll.isZoomBouncing() {
                return None;
            }
            zoom *= scroll.zoomScale();
        }
    }
    Some(zoom)
}

/// Redraws the drawn views inside `zoom` (texts, canvases) at the zoomed
/// resolution once a zoom ends, so they stay sharp instead of scaling their
/// bitmaps. Each view's backing store is capped at 4096 pixels a side.
pub(crate) fn sharpen(zoom: &UIView, scale: CGFloat) {
    let screen = zoom.window().map_or(2.0, |w| w.screen().scale());
    fn walk(view: &UIView, scale: CGFloat, screen: CGFloat) {
        for child in view.subviews().iter() {
            let drawn = child.isKindOfClass(crate::text_view::TextView::class())
                || child.isKindOfClass(crate::canvas::CanvasView::class());
            if drawn {
                let size = child.bounds().size;
                let side = size.width.max(size.height).max(1.0);
                let factor = (screen * scale.max(1.0)).min(4096.0 / side).max(screen);
                if (child.contentScaleFactor() - factor).abs() > 0.01 {
                    child.setContentScaleFactor(factor);
                    child.setNeedsDisplay();
                }
            }
            walk(&child, scale, screen);
        }
    }
    walk(zoom, scale, screen);
}

/// Whether the scroll view of `zoom` shows it enlarged.
pub(crate) fn zoomed_in(zoom: &UIView) -> bool {
    let scroll = zoom.superview();
    scroll
        .and_then(|v| v.downcast::<UIScrollView>().ok())
        .is_some_and(|scroll| scroll.zoomScale() > 1.0)
}

/// The nodes of the views inside `zoom`, each with whether the viewport of
/// its scroll view shows a part of it.
pub(crate) fn nodes_in(zoom: &UIView) -> Vec<(NodeId, bool)> {
    fn walk(view: &UIView, scroll: &UIView, found: &mut Vec<(NodeId, bool)>) {
        for child in view.subviews().iter() {
            if child.tag() > 0 {
                let frame = child.convertRect_toView(child.bounds(), Some(scroll));
                let seen = !child.isHidden() && intersects(frame, scroll.bounds());
                found.push((child.tag() as NodeId, seen));
            }
            walk(&child, scroll, found);
        }
    }
    let mut found = Vec::new();
    if let Some(scroll) = zoom.superview() {
        walk(zoom, &scroll, &mut found);
    }
    found
}

fn intersects(a: CGRect, b: CGRect) -> bool {
    a.origin.x < b.origin.x + b.size.width
        && b.origin.x < a.origin.x + a.size.width
        && a.origin.y < b.origin.y + b.size.height
        && b.origin.y < a.origin.y + a.size.height
}
