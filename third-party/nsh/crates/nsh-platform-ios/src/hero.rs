//! The heroes of an `animation="shared"` page when the user pops it (the
//! back swipe, the back button): each moves into the view it goes back to
//! along UIKit's own transition.
//!
//! The core pairs them (`ScreenConfig::hero_links`); a pop the app makes
//! runs the core's layout animations instead. A copy of each hero moves
//! above both pages in the transition's container view, animated alongside
//! the transition, so UIKit drives it with the pages: it follows the finger,
//! finishes on UIKit's curve when the finger lets go, and goes back when
//! the swipe is cancelled. The hero and its source are hidden meanwhile.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ptr::NonNull,
    rc::Rc,
};

use block2::RcBlock;
use nsh_core::{CornerRadii, HeroLink, SharedResize, geometry::px};
use objc2::{
    ClassType, MainThreadMarker, Message,
    rc::Retained,
    runtime::{AnyObject, ProtocolObject},
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGBlendMode, CGColor, CGContext, CGImage, CGPath};
use objc2_foundation::{NSNumber, NSObjectProtocol, NSString, ns_string};
use objc2_quartz_core::{
    CAAnimation, CABasicAnimation, CACornerMask, CALayer, CAMediaTiming, kCACornerCurveContinuous,
    kCAFillModeBoth,
};
use objc2_ui_kit::{
    UIColor, UIScrollView, UITransitionContextToViewControllerKey, UITransitionContextToViewKey,
    UIView, UIViewAnimationOptions, UIViewAutoresizing, UIViewControllerTransitionCoordinator,
    UIViewControllerTransitionCoordinatorContext,
};

/// A hero of the page that leaves, with the view it goes back into.
pub(crate) struct Hero {
    pub(crate) link: HeroLink,
    pub(crate) hero: Retained<UIView>,
    pub(crate) source: Retained<UIView>,
}

/// How a pop the heroes moved along ended, for the mounter.
pub(crate) trait Landing {
    /// The pop ended (`cancelled`: the page stays). Answers whether the
    /// app took the page out meanwhile.
    fn page_gone(&self, cancelled: bool) -> bool;
    /// How long the pop the app makes of a page that stayed lasts.
    fn refly_seconds(&self) -> f64;
}

/// One hero in flight.
struct Flight {
    hero: Retained<UIView>,
    source: Retained<UIView>,
    link: HeroLink,
    /// The key of this pop's animations that hide the hero and its source.
    hidden: Retained<NSString>,
    /// The hero's frame, size and corners as they show where the flight
    /// starts (mid-motion included), the frame in the window.
    from: CGRect,
    size: CGSize,
    radius: CGFloat,
    /// A picture of the hero, and its background color filling the moving
    /// frame around it.
    picture: Retained<UIView>,
    fill: Option<Fill>,
    /// Set up by the transition's animation: the moving frame, the hero's
    /// fill and picture together in it, for `sharedBounds` the source's
    /// (each side fades as a whole), and where the flight ends, in the
    /// container.
    frame: Option<Retained<UIView>>,
    hero_side: Option<Retained<UIView>>,
    source_side: Option<Retained<UIView>>,
    source_picture: Option<Retained<UIView>>,
    source_fill: Option<Fill>,
    to: CGRect,
    to_radius: CGFloat,
    /// The animations the hero and its source ran as they hid.
    before: Running,
}

/// What starts the keys of the animations that hide heroes and their
/// sources in flight. A running animation of `hidden` shows the layer
/// hidden whatever its model says, so the styles and layout the mounter
/// writes meanwhile do not bring it back.
const HIDDEN: &str = "nsh.heroHidden";

thread_local! {
    static POPS: Cell<u64> = const { Cell::new(0) };
}

/// A key of its own for each pop: a view two pops hide at once (one ends
/// while the next starts) shows once both let it.
fn hidden_key() -> Retained<NSString> {
    let n = POPS.with(|p| {
        p.set(p.get() + 1);
        p.get()
    });
    NSString::from_str(&format!("{HIDDEN}.{n}"))
}

fn hiding(key: &NSString) -> bool {
    key.to_string().starts_with(HIDDEN)
}

/// Whether a pop's flight hides `view`, or a view around it.
fn hidden_in_flight(view: &UIView) -> bool {
    let mut v = Some(view.retain());
    while let Some(view) = v {
        if view
            .layer()
            .animationKeys()
            .is_some_and(|keys| keys.iter().any(|k| hiding(&k)))
        {
            return true;
        }
        v = view.superview();
    }
    false
}

fn hide(view: &UIView, key: &NSString) {
    let animation = CABasicAnimation::animationWithKeyPath(Some(ns_string!("hidden")));
    let yes = NSNumber::new_bool(true);
    let yes: &AnyObject = &yes;
    // SAFETY: an NSNumber is a valid value for `hidden`.
    unsafe {
        animation.setFromValue(Some(yes));
        animation.setToValue(Some(yes));
    }
    // Until `show` takes it away. (An animation that never ends is one
    // test steps do not wait for.)
    animation.setDuration(f64::INFINITY);
    animation.setRemovedOnCompletion(false);
    // SAFETY: an immutable Core Animation constant.
    animation.setFillMode(unsafe { kCAFillModeBoth });
    view.layer().addAnimation_forKey(&animation, Some(key));
}

fn show(view: &UIView, key: &NSString) {
    view.layer().removeAnimationForKey(key);
}

/// The animations of some layers, by layer: those a hero and its source
/// ran when they hid.
type Running = HashMap<*const CALayer, Vec<(Retained<NSString>, Retained<CAAnimation>)>>;

/// Adds the animations of `layer` and the layers in it to `running`.
fn record(layer: &CALayer, running: &mut Running) {
    let animations: Vec<_> = layer
        .animationKeys()
        .map(|keys| {
            keys.iter()
                // SAFETY: a key the layer just listed.
                .filter_map(|k| unsafe { layer.animationForKey(&k) }.map(|a| (k, a)))
                .collect()
        })
        .unwrap_or_default();
    if !animations.is_empty() {
        running.insert(layer, animations);
    }
    // SAFETY: the layer's own sublayers, read on the main thread.
    if let Some(sublayers) = unsafe { layer.sublayers() } {
        for sub in sublayers.iter() {
            record(&sub, running);
        }
    }
}

/// Ends the animations `layer` and the layers in it started since `before`
/// at their model values: a move the core sent while the hero flew (the
/// app took the page out mid-swipe) is over once the flight lands. Those
/// that ran before (a spinner's) and those that hide views in flight go on.
fn settle(layer: &CALayer, before: &Running) {
    let ran = before.get(&std::ptr::from_ref(layer));
    for key in layer.animationKeys().iter().flat_map(|keys| keys.to_vec()) {
        // SAFETY: a key the layer just listed.
        let animation = unsafe { layer.animationForKey(&key) };
        let kept = hiding(&key)
            || ran.is_some_and(|ran| {
                ran.iter().any(|(k, a)| {
                    **k == *key && animation.as_ref().is_some_and(|b| std::ptr::eq(&**a, &**b))
                })
            });
        if !kept {
            layer.removeAnimationForKey(&key);
        }
    }
    // SAFETY: the layer's own sublayers, read on the main thread.
    if let Some(sublayers) = unsafe { layer.sublayers() } {
        for sub in sublayers.iter() {
            settle(&sub, before);
        }
    }
}

/// `view`'s bounds in the window, when it shows: in a window, not hidden,
/// and not scrolled out of any scroll view around it (as the core judges
/// a view it pairs). Only views under `within` count, when given.
fn showing(view: &UIView, within: Option<&UIView>) -> Option<CGRect> {
    let window = view.window()?;
    if let Some(within) = within
        && !view.isDescendantOfView(within)
    {
        return None;
    }
    let mut v = view.retain();
    loop {
        if v.isHidden() {
            return None;
        }
        let Some(parent) = v.superview() else {
            break;
        };
        if parent.isKindOfClass(UIScrollView::class()) {
            let r = view.convertRect_toView(view.bounds(), Some(&parent));
            intersection(r, parent.bounds())?;
        }
        v = parent;
    }
    Some(view.convertRect_toView(view.bounds(), Some(&window)))
}

/// `view`'s bounds in `window` as they show, mid-motion included.
fn presented(view: &UIView, window: &UIView) -> CGRect {
    let layer = view.layer();
    // SAFETY: the presentation copies are only read.
    match unsafe {
        (
            layer.presentationLayer(),
            window.layer().presentationLayer(),
        )
    } {
        (Some(shown), Some(window)) => shown.convertRect_toLayer(shown.bounds(), Some(&window)),
        _ => view.convertRect_toView(view.bounds(), Some(window)),
    }
}

fn intersection(a: CGRect, b: CGRect) -> Option<CGRect> {
    let x0 = a.origin.x.max(b.origin.x);
    let y0 = a.origin.y.max(b.origin.y);
    let x1 = (a.origin.x + a.size.width).min(b.origin.x + b.size.width);
    let y1 = (a.origin.y + a.size.height).min(b.origin.y + b.size.height);
    (x1 > x0 && y1 > y0).then(|| CGRect::new(CGPoint::new(x0, y0), CGSize::new(x1 - x0, y1 - y0)))
}

/// The corner radius `view` shows (one radius on its own layer; different
/// radii are drawn by a mask and read as none), mid-transition included.
fn radius(view: &UIView) -> CGFloat {
    let layer = view.layer();
    // SAFETY: the presentation copy is only read.
    let shown = unsafe { layer.presentationLayer() };
    shown.as_deref().unwrap_or(&layer).cornerRadius()
}

/// A view's background color in a moving frame: as in the core's moves, a
/// view's own paint follows its bounds and only what it holds is scaled
/// or clipped, so content that no longer fills the moving frame shows the
/// background around it, not a gap.
struct Fill {
    /// One view over the whole frame for an opaque color. A translucent
    /// one would show darker under the picture, which holds the color
    /// already: four views then fill only around the picture (above,
    /// below, left, right). Their frames follow from the frame's and the
    /// picture's, so they move with the picture in the same animation.
    views: Vec<Retained<UIView>>,
    /// Around a picture that keeps the view's round corners (a snapshot),
    /// a translucent color also fills the picture's corners outside them:
    /// a view in each corner (top left, top right, bottom right, bottom
    /// left), showing that corner of one drawing of the color outside the
    /// view's rounding, `corner` points square in a picture at the view's
    /// `size`, and scaled with it.
    corners: Corners,
    corner: CGFloat,
    size: CGSize,
}

/// The views in a picture's corners, by corner (clockwise from the top
/// left).
type Corners = Vec<(usize, Retained<UIView>)>;

impl Fill {
    /// `view`'s background color as it shows; none when it is clear.
    /// `rounded`: the picture keeps the view's corners.
    fn of(view: &UIView, rounded: bool, mtm: MainThreadMarker) -> Option<Fill> {
        let layer = view.layer();
        // SAFETY: the presentation copy is only read.
        let shown = unsafe { layer.presentationLayer() };
        let color = shown.as_deref().unwrap_or(&layer).backgroundColor()?;
        let alpha = CGColor::alpha(Some(&color));
        if alpha <= 0.0 {
            return None;
        }
        let views = (0..if alpha >= 1.0 { 1 } else { 4 })
            .map(|_| {
                let v = UIView::new(mtm);
                v.setUserInteractionEnabled(false);
                v.layer().setBackgroundColor(Some(&color));
                v
            })
            .collect();
        let size = view.bounds().size;
        let (corners, corner) = match (alpha < 1.0 && rounded)
            .then(|| outside_corners(shown.as_deref().unwrap_or(&layer), &color, size, mtm))
            .flatten()
        {
            Some((corners, corner)) => (corners, corner),
            None => (Vec::new(), 0.0),
        };
        Some(Fill {
            views,
            corners,
            corner,
            size,
        })
    }

    /// All its views, bottom to top.
    fn all(&self) -> impl Iterator<Item = &UIView> {
        self.views
            .iter()
            .chain(self.corners.iter().map(|(_, v)| v))
            .map(|v| &**v)
    }

    /// Fills `all` (the moving frame's bounds) but `picture`, the
    /// picture's frame in it: all of it when opaque or without a picture.
    fn lay_out(&self, all: CGRect, picture: Option<CGRect>) {
        let [top, bottom, left, right] = &self.views[..] else {
            for v in &self.views {
                v.setFrame(all);
            }
            return;
        };
        let Some(p) = picture else {
            top.setFrame(all);
            for v in [bottom, left, right] {
                v.setFrame(CGRect::ZERO);
            }
            return;
        };
        let (w, h) = (all.size.width, all.size.height);
        let y0 = p.origin.y.clamp(0.0, h);
        let y1 = (p.origin.y + p.size.height).clamp(y0, h);
        let x0 = p.origin.x.clamp(0.0, w);
        let x1 = (p.origin.x + p.size.width).clamp(x0, w);
        let rect =
            |x, y, width, height| CGRect::new(CGPoint::new(x, y), CGSize::new(width, height));
        top.setFrame(rect(0.0, 0.0, w, y0));
        bottom.setFrame(rect(0.0, y1, w, h - y1));
        left.setFrame(rect(0.0, y0, x0, y1 - y0));
        right.setFrame(rect(x1, y0, w - x1, y1 - y0));
        if self.size.width > 0.0 {
            let side = self.corner * p.size.width / self.size.width;
            for (i, v) in &self.corners {
                let x = if matches!(i, 1 | 2) {
                    p.origin.x + p.size.width - side
                } else {
                    p.origin.x
                };
                let y = if *i >= 2 {
                    p.origin.y + p.size.height - side
                } else {
                    p.origin.y
                };
                v.setFrame(rect(x, y, side, side));
            }
        }
    }
}

/// Views for [`Fill::corners`]: `color` outside the corners `layer`
/// rounds, for a picture of `size`. None without round corners.
fn outside_corners(
    layer: &CALayer,
    color: &CGColor,
    size: CGSize,
    mtm: MainThreadMarker,
) -> Option<(Corners, CGFloat)> {
    let radius = layer
        .cornerRadius()
        .min(size.width / 2.0)
        .min(size.height / 2.0);
    // A continuous corner reaches further along the edges than its radius.
    let corner = (2.0 * radius).min(size.width / 2.0).min(size.height / 2.0);
    if radius <= 0.0 || corner <= 0.0 {
        return None;
    }
    let masked = layer.maskedCorners();
    let order = [
        CACornerMask::LayerMinXMinYCorner,
        CACornerMask::LayerMaxXMinYCorner,
        CACornerMask::LayerMaxXMaxYCorner,
        CACornerMask::LayerMinXMaxYCorner,
    ];
    let r = |c: CACornerMask| {
        px(if masked.contains(c) {
            radius as f32
        } else {
            0.0
        })
    };
    let radii = CornerRadii {
        top_left: r(order[0]),
        top_right: r(order[1]),
        bottom_right: r(order[2]),
        bottom_left: r(order[3]),
        // SAFETY: an immutable Core Animation constant.
        continuous: *layer.cornerCurve() == *unsafe { kCACornerCurveContinuous },
    };
    // The four corners of a box twice their size, as the view rounds them.
    let all = rect(0.0, 0.0, 2.0 * corner, 2.0 * corner);
    let path = crate::decor::rounded(all, radii);
    // SAFETY: as in `drawn`; the block fills the color in the renderer's
    // live context and clears the rounded box out of it.
    let image: Retained<AnyObject> = unsafe {
        let class = objc2::runtime::AnyClass::get(c"UIGraphicsImageRenderer")?;
        let renderer: Retained<AnyObject> =
            objc2::msg_send![objc2::msg_send![class, alloc], initWithBounds: all];
        let draw = RcBlock::new(|context: *mut AnyObject| {
            let cg: *mut CGContext = objc2::msg_send![context, CGContext];
            let Some(cg) = cg.as_ref() else { return };
            CGContext::set_fill_color_with_color(Some(cg), Some(color));
            CGContext::fill_rect(Some(cg), all);
            CGContext::set_blend_mode(Some(cg), CGBlendMode::Clear);
            CGContext::add_path(Some(cg), Some(&path));
            CGContext::fill_path(Some(cg));
        });
        objc2::msg_send![&*renderer, imageWithActions: &*draw]
    };
    // SAFETY: a UIImage's own CGImage and scale.
    let (cg_image, scale): (*mut CGImage, CGFloat) = unsafe {
        (
            objc2::msg_send![&*image, CGImage],
            objc2::msg_send![&*image, scale],
        )
    };
    // SAFETY: the image the UIImage keeps, retained for the layers below.
    let cg_image = unsafe { cg_image.as_ref() }?;
    let views = (0..4)
        .filter(|&i| masked.contains(order[i]))
        .map(|i| {
            let v = UIView::new(mtm);
            v.setUserInteractionEnabled(false);
            let layer = v.layer();
            // SAFETY: a CGImage is an Objective-C object (toll-free
            // bridged), a valid `contents` object.
            unsafe { layer.setContents(Some(&*(cg_image as *const CGImage as *const AnyObject))) };
            layer.setContentsScale(scale);
            let (x, y) = (
                if matches!(i, 1 | 2) { 0.5 } else { 0.0 },
                if i >= 2 { 0.5 } else { 0.0 },
            );
            layer.setContentsRect(rect(x, y, 0.5, 0.5));
            (i, v)
        })
        .collect();
    Some((views, corner))
}

/// A picture of `view` drawn from its layers (the page below has not been
/// on screen yet), without its corners: the moving frame rounds it.
fn drawn(view: &UIView) -> Option<Retained<UIView>> {
    let bounds = view.bounds();
    // SAFETY: UIGraphicsImageRenderer draws on this (main) thread, in the
    // block it runs inside `imageWithActions:`, whose context is a live
    // `UIGraphicsImageRendererContext`; UIImageView is UIKit's.
    unsafe {
        let class = objc2::runtime::AnyClass::get(c"UIGraphicsImageRenderer")?;
        let renderer: Retained<AnyObject> =
            objc2::msg_send![objc2::msg_send![class, alloc], initWithBounds: bounds];
        let layer = view.layer();
        let draw = RcBlock::new(move |context: *mut AnyObject| {
            let cg: *mut objc2_core_graphics::CGContext = objc2::msg_send![context, CGContext];
            if let Some(cg) = cg.as_ref() {
                // Put back before the transaction ends: it never shows.
                let radius = layer.cornerRadius();
                crate::decor::quiet(|| layer.setCornerRadius(0.0));
                nsh_platform_apple::layer_picture::render(&layer, cg);
                crate::decor::quiet(|| layer.setCornerRadius(radius));
            }
        });
        let image: Option<Retained<AnyObject>> =
            objc2::msg_send![&*renderer, imageWithActions: &*draw];
        let class = objc2::runtime::AnyClass::get(c"UIImageView")?;
        let shown: Option<Retained<UIView>> =
            objc2::msg_send![objc2::msg_send![class, alloc], initWithImage: &*image?];
        shown
    }
}

/// A picture of `hero` as it shows, without the heroes of `going` in it:
/// those move on their own (a hero in another whose source is not in the
/// other's source), or, when theirs does not show, go back in it
/// ([`put_back`]). The mask that leaves them out of the screen's picture
/// is kept at its size as it moves ([`fit_masks`]).
fn picture(
    hero: &UIView,
    going: &[(Hero, CGRect)],
    mtm: MainThreadMarker,
) -> Option<Retained<UIView>> {
    let inner: Vec<Retained<CALayer>> = going
        .iter()
        .filter(|(h, _)| !std::ptr::eq::<UIView>(&*h.hero, hero) && h.hero.isDescendantOfView(hero))
        .map(|(h, _)| h.hero.layer())
        .collect();
    let shown = hero.snapshotViewAfterScreenUpdates(false)?;
    if inner.is_empty() {
        return Some(shown);
    }
    // A snapshot is of what the screen shows, the heroes in it included
    // until a commit hides them; a drawing of the layers misses what only
    // the screen has (GPU frames, video, blur). So the screen's picture
    // without the places of those heroes, and those places drawn without
    // them.
    let bounds = hero.bounds();
    let scale = hero
        .window()
        .map_or(hero.contentScaleFactor(), |w| w.screen().scale());
    let holes: Vec<CGRect> = inner
        .iter()
        .filter_map(|l| place(l, &hero.layer(), bounds, scale))
        .collect();
    let all = CGRect::new(CGPoint::ZERO, bounds.size);
    let picture = UIView::new(mtm);
    picture.setUserInteractionEnabled(false);
    picture.setFrame(all);
    shown.setFrame(all);
    shown.setAutoresizingMask(scaled());
    picture.addSubview(&shown);
    let mask = UIView::new(mtm);
    mask.setFrame(all);
    for (rect, hole) in pieces(bounds, &holes) {
        let at = CGRect::new(
            CGPoint::new(
                rect.origin.x - bounds.origin.x,
                rect.origin.y - bounds.origin.y,
            ),
            rect.size,
        );
        // A place the mask leaves out is always drawn in: without a drawing
        // (never seen), no picture, as without a snapshot.
        let piece = if hole {
            drawn_without(hero, &inner, rect)?
        } else {
            let opaque = UIView::new(mtm);
            opaque.setBackgroundColor(Some(&UIColor::blackColor()));
            opaque
        };
        piece.setFrame(at);
        piece.setAutoresizingMask(scaled());
        if hole { &picture } else { &mask }.addSubview(&piece);
    }
    shown.setMaskView(Some(&mask));
    Some(picture)
}

/// Keeps the masks in `view` at the size of the views they mask: its
/// picture's own, and those of the pictures put back in it. A mask is not
/// in the view tree, so it does not scale with them by itself.
fn fit_masks(view: &UIView) {
    if let Some(mask) = view.maskView() {
        mask.setFrame(CGRect::new(CGPoint::ZERO, view.bounds().size));
    }
    for sub in view.subviews().iter() {
        fit_masks(&sub);
    }
}

/// Where the layer `inner` shows in `hero`'s bounds as the screen shows
/// it (mid-animation included), with what it draws around itself (outer
/// shadows), out to whole pixels at `scale`.
fn place(inner: &CALayer, hero: &CALayer, bounds: CGRect, scale: CGFloat) -> Option<CGRect> {
    // SAFETY: the presentation copies are only read.
    let (inner, hero) = match unsafe { (inner.presentationLayer(), hero.presentationLayer()) } {
        (Some(inner), Some(hero)) => (inner, hero),
        _ => (inner.retain(), hero.retain()),
    };
    let inner = &*inner;
    let mut reach = inner.bounds();
    let shadowed = |l: &CALayer, r: CGRect| {
        let offset = l.shadowOffset();
        let blur = 3.0 * l.shadowRadius() + offset.width.abs().max(offset.height.abs());
        let shape = l
            .shadowPath()
            .map_or(l.bounds(), |p| CGPath::bounding_box(Some(&p)));
        union(r, l.convertRect_toLayer(grow(shape, blur), Some(inner)))
    };
    if inner.shadowOpacity() > 0.0 {
        reach = shadowed(inner, reach);
    }
    if !inner.masksToBounds() {
        // SAFETY: the layer's own sublayers, read on the main thread.
        for sub in unsafe { inner.sublayers() }.iter().flat_map(|s| s.to_vec()) {
            if sub.shadowOpacity() > 0.0 && !sub.isHidden() {
                reach = shadowed(&sub, reach);
            }
        }
    }
    // And a little more: scaled down on the way, the picture's pixels at
    // the edge of the place blend into the pixel beyond it.
    let r = inner.convertRect_toLayer(grow(reach, 4.0), Some(&hero));
    let (x0, y0) = (
        (r.origin.x * scale).floor() / scale,
        (r.origin.y * scale).floor() / scale,
    );
    let x1 = ((r.origin.x + r.size.width) * scale).ceil() / scale;
    let y1 = ((r.origin.y + r.size.height) * scale).ceil() / scale;
    intersection(
        CGRect::new(CGPoint::new(x0, y0), CGSize::new(x1 - x0, y1 - y0)),
        bounds,
    )
}

fn grow(r: CGRect, by: CGFloat) -> CGRect {
    CGRect::new(
        CGPoint::new(r.origin.x - by, r.origin.y - by),
        CGSize::new(r.size.width + 2.0 * by, r.size.height + 2.0 * by),
    )
}

fn union(a: CGRect, b: CGRect) -> CGRect {
    let x0 = a.origin.x.min(b.origin.x);
    let y0 = a.origin.y.min(b.origin.y);
    let x1 = (a.origin.x + a.size.width).max(b.origin.x + b.size.width);
    let y1 = (a.origin.y + a.size.height).max(b.origin.y + b.size.height);
    CGRect::new(CGPoint::new(x0, y0), CGSize::new(x1 - x0, y1 - y0))
}

/// `bounds` cut into rectangles, each in `holes` (true) or clear of them:
/// rows between the holes' top and bottom edges, each cut where the holes
/// across it start and end.
fn pieces(bounds: CGRect, holes: &[CGRect]) -> Vec<(CGRect, bool)> {
    let edges = |a: fn(&CGRect) -> CGFloat, b: fn(&CGRect) -> CGFloat, lo: CGFloat, hi: CGFloat| {
        let mut v: Vec<CGFloat> = holes.iter().flat_map(|h| [a(h), b(h)]).collect();
        v.extend([lo, hi]);
        v.sort_by(CGFloat::total_cmp);
        v.dedup();
        v
    };
    let (left, top) = (bounds.origin.x, bounds.origin.y);
    let (right, bottom) = (left + bounds.size.width, top + bounds.size.height);
    let ys = edges(|h| h.origin.y, |h| h.origin.y + h.size.height, top, bottom);
    let mut out = Vec::new();
    for row in ys.windows(2) {
        let (y0, y1) = (row[0], row[1]);
        let across: Vec<&CGRect> = holes
            .iter()
            .filter(|h| h.origin.y <= y0 && h.origin.y + h.size.height >= y1)
            .collect();
        let mut xs: Vec<CGFloat> = across
            .iter()
            .flat_map(|h| [h.origin.x, h.origin.x + h.size.width])
            .chain([left, right])
            .collect();
        xs.sort_by(CGFloat::total_cmp);
        xs.dedup();
        // Neighbors of the same kind join.
        let mut run: Option<(CGFloat, CGFloat, bool)> = None;
        for col in xs.windows(2) {
            let (x0, x1) = (col[0], col[1]);
            let held = across
                .iter()
                .any(|h| h.origin.x <= x0 && h.origin.x + h.size.width >= x1);
            run = match run {
                Some((a, _, kind)) if kind == held => Some((a, x1, kind)),
                Some((a, b, kind)) => {
                    out.push((rect(a, y0, b - a, y1 - y0), kind));
                    Some((x0, x1, held))
                }
                None => Some((x0, x1, held)),
            };
        }
        if let Some((a, b, kind)) = run {
            out.push((rect(a, y0, b - a, y1 - y0), kind));
        }
    }
    out
}

fn rect(x: CGFloat, y: CGFloat, width: CGFloat, height: CGFloat) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(width, height))
}

/// A view that keeps its place and size in its superview's bounds as they
/// change (it scales with a picture it is in).
fn scaled() -> UIViewAutoresizing {
    UIViewAutoresizing::FlexibleLeftMargin
        | UIViewAutoresizing::FlexibleWidth
        | UIViewAutoresizing::FlexibleRightMargin
        | UIViewAutoresizing::FlexibleTopMargin
        | UIViewAutoresizing::FlexibleHeight
        | UIViewAutoresizing::FlexibleBottomMargin
}

/// `rect` of `view` drawn from its layers, without the layers `left_out`
/// in it: hidden in the model for the drawing only and put back before the
/// transaction ends, so it never shows. The model is changed, not the
/// presentation copies: a copy is read-only while its layer animates.
fn drawn_without(
    view: &UIView,
    left_out: &[Retained<CALayer>],
    rect: CGRect,
) -> Option<Retained<UIView>> {
    let mut hidden = Unhide(Vec::new());
    crate::decor::quiet(|| {
        for l in left_out.iter().filter(|l| !l.isHidden()) {
            l.setHidden(true);
            hidden.0.push(l.clone());
        }
    });
    let image = image_of(&view.layer(), rect);
    drop(hidden);
    image_view(&*image?)
}

/// Layers hidden for a drawing, shown again however the drawing ends.
struct Unhide(Vec<Retained<CALayer>>);

impl Drop for Unhide {
    fn drop(&mut self) {
        crate::decor::quiet(|| self.0.iter().for_each(|l| l.setHidden(false)));
    }
}

/// `rect` of `layer`'s coordinates drawn into a UIImage.
fn image_of(layer: &CALayer, rect: CGRect) -> Option<Retained<AnyObject>> {
    // SAFETY: as in `drawn`; `initWithBounds:` draws `rect` of the layer's
    // coordinates.
    unsafe {
        let class = objc2::runtime::AnyClass::get(c"UIGraphicsImageRenderer")?;
        let renderer: Retained<AnyObject> =
            objc2::msg_send![objc2::msg_send![class, alloc], initWithBounds: rect];
        let draw = RcBlock::new(|context: *mut AnyObject| {
            let cg: *mut CGContext = objc2::msg_send![context, CGContext];
            if let Some(cg) = cg.as_ref() {
                nsh_platform_apple::layer_picture::render(layer, cg);
            }
        });
        objc2::msg_send![&*renderer, imageWithActions: &*draw]
    }
}

/// A view showing the UIImage `image`.
fn image_view(image: &AnyObject) -> Option<Retained<UIView>> {
    // SAFETY: UIKit's UIImageView, made with a UIImage.
    unsafe {
        let class = objc2::runtime::AnyClass::get(c"UIImageView")?;
        objc2::msg_send![objc2::msg_send![class, alloc], initWithImage: image]
    }
}

/// Where content of size `content` goes in bounds of size `bounds`:
/// clipped at its size from their corner, or scaled to fill their width,
/// centered (`sharedResize="layout"` is scaled: a picture cannot be laid
/// out anew).
fn content_frame(resize: SharedResize, content: CGSize, bounds: CGSize) -> CGRect {
    if resize == SharedResize::Clip || content.width <= 0.0 {
        return CGRect::new(CGPoint::ZERO, content);
    }
    let k = bounds.width / content.width;
    let height = content.height * k;
    CGRect::new(
        CGPoint::new(0.0, (bounds.height - height) / 2.0),
        CGSize::new(bounds.width, height),
    )
}

/// Moves `heroes` along the pop `coordinator` runs of the page whose view
/// is `page` (those that show, at both ends, and that no other pop moves),
/// and tells `landing` how the pop ended, also when none shows. Returns
/// false when UIKit refuses (the transition is already ending): none
/// moves.
pub(crate) fn fly(
    coordinator: &ProtocolObject<dyn UIViewControllerTransitionCoordinator>,
    page: &UIView,
    heroes: Vec<Hero>,
    landing: Rc<dyn Landing>,
    mtm: MainThreadMarker,
) -> bool {
    let page_rect = showing(page, None);
    let hidden = hidden_key();
    // Measured and pictured before the transition moves anything: first
    // which heroes go, before this pop hides any of them (a hero hidden
    // then is another pop's).
    let going: Vec<(Hero, CGRect)> = heroes
        .into_iter()
        .filter_map(|h| {
            let page_rect = page_rect?;
            showing(&h.hero, Some(page))?;
            // A pop still landing (an interrupted one) hides it: there is
            // nothing to picture.
            if hidden_in_flight(&h.hero) {
                return None;
            }
            let window = h.hero.window()?;
            let from = presented(&h.hero, &window);
            intersection(from, page_rect)?;
            Some((h, from))
        })
        .collect();
    let flights: Vec<Flight> = going
        .iter()
        .filter_map(|(h, from)| {
            let picture = picture(&h.hero, &going, mtm)?;
            Some(Flight {
                radius: radius(&h.hero),
                fill: Fill::of(&h.hero, true, mtm),
                hidden: hidden.clone(),
                hero: h.hero.clone(),
                source: h.source.clone(),
                link: h.link,
                from: *from,
                size: from.size,
                picture,
                frame: None,
                source_picture: None,
                source_fill: None,
                hero_side: None,
                source_side: None,
                to: CGRect::ZERO,
                to_radius: 0.0,
                before: Running::new(),
            })
        })
        .collect();
    let flights = Rc::new(RefCell::new(flights));
    let page = page.retain();
    let moving = flights.clone();
    let animation = RcBlock::new(
        move |context: NonNull<
            ProtocolObject<dyn UIViewControllerTransitionCoordinatorContext>,
        >| {
            // SAFETY: UIKit passes a live context to the animation.
            let context = unsafe { context.as_ref() };
            if let Some(page_rect) = page_rect {
                take_off(context, &page, page_rect, &mut moving.borrow_mut(), mtm);
            }
        },
    );
    let landed = flights.clone();
    let completion = RcBlock::new(
        move |context: NonNull<
            ProtocolObject<dyn UIViewControllerTransitionCoordinatorContext>,
        >| {
            // SAFETY: UIKit passes a live context to the completion.
            let cancelled = unsafe { context.as_ref() }.isCancelled();
            let flights = std::mem::take(&mut *landed.borrow_mut());
            land(flights, cancelled, &*landing, mtm);
        },
    );
    coordinator.animateAlongsideTransition_completion(Some(&animation), Some(&completion))
}

/// The transition's animation: the pictures go above both pages, the
/// heroes and their sources hide, and the pictures move to the sources.
fn take_off(
    context: &ProtocolObject<dyn UIViewControllerTransitionCoordinatorContext>,
    page: &UIView,
    page_rect: CGRect,
    flights: &mut [Flight],
    mtm: MainThreadMarker,
) {
    let container = context.containerView();
    // The page below, now in the container: it ends where the page that
    // leaves was.
    // SAFETY: UIKit's immutable key.
    let below = unsafe { context.viewForKey(UITransitionContextToViewKey) }.or_else(|| {
        // SAFETY: UIKit's immutable key.
        unsafe { context.viewControllerForKey(UITransitionContextToViewControllerKey) }
            .and_then(|c| c.viewIfLoaded())
    });
    let page_at = container.convertRect_fromView(page_rect, None);
    let flights = RefCell::new(flights);
    let start = RcBlock::new(|| {
        for f in flights.borrow_mut().iter_mut() {
            // The source shows once the page below is in: anywhere but on
            // the page that leaves, not scrolled away.
            let source_in_below = below
                .as_ref()
                .is_some_and(|b| f.source.isDescendantOfView(b));
            if f.source.isDescendantOfView(page) || showing(&f.source, None).is_none() {
                continue;
            }
            // In the page below, where it is once that page is in place
            // (the page may start off to the side); elsewhere, where it is.
            f.to = match below.as_ref().filter(|_| source_in_below) {
                Some(b) => {
                    let r = f.source.convertRect_toView(f.source.bounds(), Some(b));
                    CGRect::new(
                        CGPoint::new(r.origin.x + page_at.origin.x, r.origin.y + page_at.origin.y),
                        r.size,
                    )
                }
                None => f
                    .source
                    .convertRect_toView(f.source.bounds(), Some(&container)),
            };
            f.to_radius = radius(&f.source);
            let from = container.convertRect_fromView(f.from, None);
            let frame = UIView::new(mtm);
            frame.setClipsToBounds(true);
            frame.setUserInteractionEnabled(false);
            frame.setFrame(from);
            let layer = frame.layer();
            // The corners of the end that has them (a radius on its own
            // layer; none reads as all corners).
            let rounded = if f.radius > 0.0 { &f.hero } else { &f.source }.layer();
            layer.setCornerRadius(f.radius);
            layer.setCornerCurve(&rounded.cornerCurve());
            layer.setMaskedCorners(rounded.maskedCorners());
            let side = |fill: &Option<Fill>, picture: Option<&UIView>| {
                let side = UIView::new(mtm);
                side.setUserInteractionEnabled(false);
                let fills = fill.iter().flat_map(Fill::all);
                for v in fills.chain(picture) {
                    side.addSubview(v);
                }
                frame.addSubview(&side);
                side
            };
            f.hero_side = Some(side(&f.fill, Some(&f.picture)));
            if f.link.bounds {
                // The source's content fades in as the hero's fades out.
                f.source_fill = Fill::of(&f.source, false, mtm);
                f.source_picture = drawn(&f.source);
                f.source_side = Some(side(&f.source_fill, f.source_picture.as_deref()));
            }
            lay_out(f, from.size, false);
            // In the order the core stacks them: the last one on top.
            container.addSubview(&frame);
            record(&f.hero.layer(), &mut f.before);
            record(&f.source.layer(), &mut f.before);
            hide(&f.hero, &f.hidden);
            hide(&f.source, &f.hidden);
            f.frame = Some(frame);
        }
        // A hero that does not move (its source does not show, or leaves
        // with the page) but was left out of the picture of one it is in
        // would show in neither: it goes back where it was in that picture
        // and scales with it.
        let flights = flights.borrow();
        for f in flights.iter().filter(|f| f.frame.is_none()) {
            if let Some(outer) = outer(f, &flights) {
                put_back(f, outer);
            }
        }
    });
    UIView::performWithoutAnimation(&start, mtm);
    // Animated by the transition, on its time line.
    for f in flights.borrow().iter() {
        let Some(frame) = &f.frame else { continue };
        frame.setFrame(f.to);
        // UIKit animates a view's own layer's radius with the view.
        frame.layer().setCornerRadius(f.to_radius);
        lay_out(f, f.to.size, true);
    }
}

/// The flight of the innermost other hero that `f`'s hero is in: every
/// such one's picture leaves `f`'s hero out.
fn outer<'a>(f: &Flight, flights: &'a [Flight]) -> Option<&'a Flight> {
    flights
        .iter()
        .filter(|o| {
            !std::ptr::eq::<UIView>(&*o.hero, &*f.hero) && f.hero.isDescendantOfView(&o.hero)
        })
        .reduce(|a, b| {
            if b.hero.isDescendantOfView(&a.hero) {
                b
            } else {
                a
            }
        })
}

/// Puts `f`'s picture into `outer`'s where its hero is in `outer`'s hero,
/// at the picture's present scale, to follow it as it is laid out.
fn put_back(f: &Flight, outer: &Flight) {
    let bounds = outer.hero.bounds();
    let into = outer.picture.bounds();
    if bounds.size.width <= 0.0 || bounds.size.height <= 0.0 {
        return;
    }
    let kx = into.size.width / bounds.size.width;
    let ky = into.size.height / bounds.size.height;
    let r = f
        .hero
        .convertRect_toView(f.hero.bounds(), Some(&outer.hero));
    f.picture.setFrame(CGRect::new(
        CGPoint::new(
            into.origin.x + (r.origin.x - bounds.origin.x) * kx,
            into.origin.y + (r.origin.y - bounds.origin.y) * ky,
        ),
        CGSize::new(r.size.width * kx, r.size.height * ky),
    ));
    f.picture.setAutoresizingMask(scaled());
    fit_masks(&f.picture);
    outer.picture.addSubview(&f.picture);
}

/// Places what flight `f`'s frame holds in it at `size`: the pictures as
/// their resize says, the fills around them; for `sharedBounds`, showing
/// the hero's or (`at_source`) the source's.
fn lay_out(f: &Flight, size: CGSize, at_source: bool) {
    let all = CGRect::new(CGPoint::ZERO, size);
    for v in [&f.hero_side, &f.source_side].into_iter().flatten() {
        v.setFrame(all);
    }
    let picture = content_frame(f.link.hero_resize, f.size, size);
    f.picture.setFrame(picture);
    fit_masks(&f.picture);
    if let Some(fill) = &f.fill {
        fill.lay_out(all, Some(picture));
    }
    let source = f.source_picture.as_ref().map(|p| {
        let frame = content_frame(f.link.source_resize, f.source.bounds().size, size);
        p.setFrame(frame);
        frame
    });
    if let Some(fill) = &f.source_fill {
        fill.lay_out(all, source);
    }
    if let (Some(hero), Some(source)) = (&f.hero_side, &f.source_side) {
        hero.setAlpha(if at_source { 0.0 } else { 1.0 });
        source.setAlpha(if at_source { 1.0 } else { 0.0 });
    }
}

/// The pop ended: the heroes and their sources show again where the
/// pictures are. When the app took the page out meanwhile, what the core
/// moved under the pictures ends where it was going; and if the swipe was
/// cancelled, the page still goes, by the app's pop, and the pictures
/// move from the heroes to the sources with it.
fn land(flights: Vec<Flight>, cancelled: bool, landing: &dyn Landing, mtm: MainThreadMarker) {
    let gone = landing.page_gone(cancelled);
    let flown: Vec<Flight> = flights.into_iter().filter(|f| f.frame.is_some()).collect();
    if gone {
        for f in &flown {
            settle(&f.source.layer(), &f.before);
            settle(&f.hero.layer(), &f.before);
        }
    }
    if gone && cancelled && !flown.is_empty() {
        refly(flown, landing.refly_seconds(), mtm);
        return;
    }
    for f in flown {
        if let Some(frame) = &f.frame {
            frame.removeFromSuperview();
        }
        show(&f.hero, &f.hidden);
        show(&f.source, &f.hidden);
    }
}

/// The swipe was cancelled after the app took the page out: the app's pop
/// follows at once, and the pictures move from where the heroes are back
/// to the sources with it, above the stack.
fn refly(flights: Vec<Flight>, seconds: f64, mtm: MainThreadMarker) {
    let Some(window) = flights
        .iter()
        .find_map(|f| f.frame.as_ref().and_then(|frame| frame.window()))
    else {
        for f in &flights {
            show(&f.hero, &f.hidden);
            show(&f.source, &f.hidden);
        }
        return;
    };
    let flights = Rc::new(flights);
    // Where each lands, in the window, worked out before moving them.
    let targets: Vec<CGRect> = flights
        .iter()
        .map(|f| {
            f.frame
                .as_ref()
                .and_then(|frame| frame.superview())
                .map_or(f.to, |c| c.convertRect_toView(f.to, Some(&window)))
        })
        .collect();
    let lift = RcBlock::new(|| {
        for f in flights.iter() {
            let Some(frame) = &f.frame else { continue };
            frame.removeFromSuperview();
            window.addSubview(frame);
            frame.setFrame(f.from);
            frame.layer().setCornerRadius(f.radius);
            lay_out(f, f.from.size, false);
        }
    });
    UIView::performWithoutAnimation(&lift, mtm);
    drop(lift);
    let moving = flights.clone();
    let animation = RcBlock::new(move || {
        for (f, to) in moving.iter().zip(&targets) {
            let Some(frame) = &f.frame else { continue };
            frame.setFrame(*to);
            frame.layer().setCornerRadius(f.to_radius);
            lay_out(f, to.size, true);
        }
    });
    let completion = RcBlock::new(move |_finished: objc2::runtime::Bool| {
        for f in flights.iter() {
            settle(&f.source.layer(), &f.before);
            if let Some(frame) = &f.frame {
                frame.removeFromSuperview();
            }
            show(&f.hero, &f.hidden);
            show(&f.source, &f.hidden);
        }
    });
    UIView::animateWithDuration_delay_options_animations_completion(
        seconds,
        0.0,
        UIViewAnimationOptions::CurveEaseInOut,
        &animation,
        Some(&completion),
        mtm,
    );
}
