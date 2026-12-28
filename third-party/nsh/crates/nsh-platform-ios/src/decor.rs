//! Backgrounds, borders, rounded corners, clipping and shadows, all drawn by
//! Core Animation (no `drawRect`, no offscreen bitmaps where avoidable).
//!
//! The cheap path is the view's own layer: `cornerRadius` + `maskedCorners`
//! covers every shape whose rounded corners share one radius. Only corners
//! with different radii need shape layers, and only a view that both clips
//! its children and draws outside its bounds (an outer box shadow, an
//! outline) needs an extra content view (clipping a layer also clips what it
//! draws outside).
//!
//! A `drop-shadow()` filter is the layer's own shadow: it follows the
//! content. Known limits: scroll views and lists take one radius (the
//! largest); a `<text>` with different radii is masked.

use nsh_core::{
    BorderStyle, Borders, Color, CornerRadii, ImageRendering, ObjectPosition, Points, ResizeMode,
    SharedResize, ViewStyle,
    geometry::{Point, px, size},
};
use nsh_platform_apple::border_parts::parts_path;
use objc2::{
    MainThreadMarker, MainThreadOnly, Message, msg_send, rc::Retained, runtime::AnyObject,
};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGImage, CGMutablePath};
use objc2_foundation::{NSArray, NSNumber, NSString, ns_string};
use objc2_quartz_core::{
    CAAnimation, CABasicAnimation, CACornerMask, CALayer, CAMediaTiming, CAShapeLayer,
    CASpringAnimation, CATransaction, CATransform3D, kCACornerCurveCircular,
    kCACornerCurveContinuous, kCAFillRuleEvenOdd, kCAFilterLinear, kCAFilterNearest,
    kCAGravityResize, kCALineCapRound,
};
use objc2_ui_kit::{UIBezierPath, UIColor, UIImage, UIView, UIViewAutoresizing};

/// Fills sit behind the children. Borders too (CSS), except where the
/// children are clipped: there the layer's own border, which Core Animation
/// always draws in front, looks the same and needs no shape.
const BEHIND: CGFloat = -1024.0;
const BORDER_BEHIND: CGFloat = BEHIND + 1.0;
const IN_FRONT: CGFloat = 1024.0;

/// What a native view is, as far as decoration goes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Has children; can host a content view.
    View,
    /// Draws its content in the layer itself (below any sublayer).
    Text,
    /// Shows an image in an [`Decor::image`] sublayer.
    Image,
    /// Always clips; sublayers would scroll with the content.
    Scroll,
}

/// Extra layers of one view, created on demand.
#[derive(Default)]
pub(crate) struct Decor {
    /// Background for corners of different radii.
    fill: Option<Retained<CAShapeLayer>>,
    /// Border for corners of different radii.
    stroke: Option<Retained<CAShapeLayer>>,
    /// Clip shape for corners of different radii.
    mask: Option<Retained<CAShapeLayer>>,
    /// Holds the children while the view both clips them and casts a shadow.
    content: Option<Retained<UIView>>,
    /// Holds the children while a shader effect or transition draws them
    /// ([`crate::shader`]), inside [`Decor::content`] when there is one.
    effect: Option<Retained<UIView>>,
    /// Holds the children, and the paint behind them, inside interactive
    /// glass's content view ([`crate::visual::hosts_glass`]); the other
    /// holders go inside it.
    glass: Option<Retained<UIView>>,
    /// Image content (image views only): clips the picture to the view's
    /// shape.
    image: Option<Retained<CALayer>>,
    /// The image itself, inside [`Decor::image`], framed where the resize
    /// mode and the position put it.
    picture: Option<Retained<CALayer>>,
    /// How the image fits.
    mode: ResizeMode,
    /// Where the fitted image sits.
    position: ObjectPosition,
    /// `imageRendering`: how the picture is magnified.
    rendering: ImageRendering,
    /// The image, kept to switch between plain and tinted display.
    contents: Option<(Retained<CGImage>, CGFloat)>,
    /// Its natural size in points (the source's, not the decoded raster's
    /// pixels over the screen scale), for `none` and `scale-down`.
    natural: (f32, f32),
    /// `tintColor`: the image layer shows this color through a mask of the
    /// image.
    tint: Option<(Color, Retained<CALayer>)>,
    /// Borders whose sides differ: one even-odd ring per color.
    ring: Vec<Retained<CAShapeLayer>>,
    /// On scroll views, viewport-fixed layers pinned by `NshScrollView`:
    /// `back` holds `fill`, gradients and inset shadows (below content, as on
    /// a view); `front` holds `stroke`, `ring`, outline and brightness veil.
    back_overlay: Option<Retained<CALayer>>,
    front_overlay: Option<Retained<CALayer>>,
    /// The shapes depend on the view's size: update them on resize.
    sized: bool,
    /// Layered shadows, gradients, outline, backdrop blur.
    visual: crate::visual::Visual,
    /// A shared element's move runs (`MountItem::FrameContent`): the
    /// children clip to the moving bounds whatever the view's `overflow`,
    /// and to be scaled they sit in [`Decor::content`]
    /// ([`Decor::scale_content`]).
    follow: Option<SharedResize>,
    /// The last of the moves [`Decor::follow`] went with, so the end of an
    /// earlier one ([`Decor::follow_ended`]) leaves a later one running.
    follows: u64,
}

impl Decor {
    /// Decoration of an image view: the image lives in its own clipped
    /// sublayer, so the view's layer can cast an unclipped shadow, and in
    /// a picture layer inside that, framed where it is fitted.
    pub(crate) fn for_image() -> Self {
        let image = CALayer::new();
        image.setMasksToBounds(true);
        let picture = CALayer::new();
        // SAFETY: an immutable Core Animation constant.
        picture.setContentsGravity(unsafe { kCAGravityResize });
        image.addSublayer(&picture);
        Self {
            image: Some(image),
            picture: Some(picture),
            sized: true,
            ..Self::default()
        }
    }

    /// The view children are added to.
    pub(crate) fn container<'a>(&'a self, view: &'a UIView) -> &'a UIView {
        self.effect
            .as_deref()
            .or(self.content.as_deref())
            .or(self.glass.as_deref())
            .unwrap_or(view)
    }

    /// Moves the children of `view` into a view of their own, which a
    /// shader that draws them masks while its frames show instead (`on`),
    /// or back out of it; that view.
    pub(crate) fn set_effect(&mut self, view: &UIView, on: bool) -> Option<Retained<UIView>> {
        let parent = self
            .content
            .as_deref()
            .or(self.glass.as_deref())
            .unwrap_or(view);
        match (on, &self.effect) {
            (true, None) => {
                let effect = UIView::new(view.mtm());
                effect.setFrame(parent.bounds());
                effect.setAutoresizingMask(
                    UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight,
                );
                let children = parent.subviews();
                parent.addSubview(&effect);
                // The backdrop blur is the view's own, below its background,
                // not a child the shader draws: masked with the children, it
                // would show nowhere.
                let backdrop = self.visual.backdrop_view();
                for child in children.iter() {
                    if !backdrop.is_some_and(|b| std::ptr::eq(b, &*child)) {
                        effect.addSubview(&child);
                    }
                }
                self.effect = Some(effect);
            }
            (false, Some(effect)) => {
                for child in effect.subviews().iter() {
                    parent.insertSubview_belowSubview(&child, effect);
                }
                effect.removeFromSuperview();
                self.effect = None;
            }
            _ => {}
        }
        self.effect.clone()
    }

    /// True if [`Decor::apply`] must run again when the view is resized.
    #[inline]
    pub(crate) fn sized(&self) -> bool {
        self.sized
    }

    /// Shows `image` with its natural size in points (fading in over `fade`
    /// seconds); an animated image plays its frames, forever.
    pub(crate) fn set_image(&mut self, image: Option<(&UIImage, (f32, f32))>, fade: f64) {
        self.natural = image.map_or((0.0, 0.0), |(_, natural)| natural);
        // SAFETY: plain getters on a valid image.
        self.contents = image.and_then(|(i, _)| unsafe { i.CGImage().map(|cg| (cg, i.scale())) });
        let Some(layer) = self.picture.clone() else {
            return;
        };
        let key = objc2_foundation::ns_string!("frames");
        layer.removeAnimationForKey(key);
        if fade > 0.0 {
            // A crossfade from what was shown (nothing or a placeholder).
            let transition = objc2_quartz_core::CATransition::animation();
            transition.setDuration(fade);
            // SAFETY: an immutable Core Animation constant.
            transition.setType(unsafe { objc2_quartz_core::kCATransitionFade });
            layer.addAnimation_forKey(&transition, Some(objc2_foundation::ns_string!("fade")));
            self.show_contents();
        } else {
            quiet(|| self.show_contents());
        }
        quiet(|| self.fit_contents());
        // SAFETY: plain getters on a valid image.
        let frames = image.and_then(|(i, _)| unsafe { i.images().map(|f| (f, i.duration())) });
        if let Some((frames, duration)) = frames.filter(|(f, _)| f.count() > 1)
            && self.tint.is_none()
        {
            let values: Vec<Retained<AnyObject>> = frames
                .iter()
                // SAFETY: plain getters; CGImages are valid `contents` values.
                .filter_map(|f| unsafe { f.CGImage() })
                .map(|cg| unsafe { Retained::cast_unchecked::<AnyObject>(cg) })
                .collect();
            let animation = objc2_quartz_core::CAKeyframeAnimation::animationWithKeyPath(Some(
                objc2_foundation::ns_string!("contents"),
            ));
            // SAFETY: an array of CGImages, valid `contents` values.
            unsafe { animation.setValues(Some(&NSArray::from_retained_slice(&values))) };
            // SAFETY: an immutable Core Animation constant.
            animation.setCalculationMode(unsafe { objc2_quartz_core::kCAAnimationDiscrete });
            animation.setDuration(duration);
            animation.setRepeatCount(f32::INFINITY);
            animation.setRemovedOnCompletion(false);
            layer.addAnimation_forKey(&animation, Some(key));
        }
    }

    /// Puts the image into the picture layer, or into the tint mask.
    fn show_contents(&self) {
        let Some(layer) = &self.picture else { return };
        let target = match &self.tint {
            Some((_, tint)) => {
                // SAFETY: clearing the contents.
                unsafe { layer.setContents(None) };
                match tint.mask() {
                    Some(mask) => mask,
                    None => return,
                }
            }
            None => layer.clone(),
        };
        if let Some((_, scale)) = &self.contents {
            target.setContentsScale(*scale);
        }
        // SAFETY: a CGImage is a valid `contents` object.
        unsafe {
            target.setContents(
                self.contents
                    .as_ref()
                    .map(|(c, _)| &*(&**c as *const CGImage as *const AnyObject)),
            )
        };
    }

    pub(crate) fn picture(&self) -> Option<&CALayer> {
        self.picture.as_deref()
    }

    /// How the image fits the view.
    pub(crate) fn resize_mode(&self) -> ResizeMode {
        self.mode
    }

    /// The frame the picture layer sits at, for tests.
    #[cfg(test)]
    pub(crate) fn picture_frame(&self) -> CGRect {
        self.picture.as_ref().map_or(CGRect::ZERO, |p| p.frame())
    }

    /// How an image view fits its image (`objectFit`), where it places
    /// it (`objectPosition`) and how it scales its pixels (`imageRendering`).
    pub(crate) fn set_fit(
        &mut self,
        mode: ResizeMode,
        position: ObjectPosition,
        rendering: ImageRendering,
    ) {
        if self.mode != mode || self.position != position || self.rendering != rendering {
            self.mode = mode;
            self.position = position;
            self.rendering = rendering;
            quiet(|| self.fit_contents());
        }
    }

    /// Frames the picture layer (and the tint in it) where the resize mode
    /// and the position put the image in the image layer, which crops what
    /// reaches outside.
    fn fit_contents(&self) {
        let (Some(layer), Some(picture)) = (&self.image, &self.picture) else {
            return;
        };
        let bounds = layer.bounds().size;
        let natural = size(px(self.natural.0), px(self.natural.1));
        let bounds = size(px(bounds.width as f32), px(bounds.height as f32));
        let fitted = self.mode.fit(natural, bounds, self.position);
        let frame = CGRect::new(
            CGPoint::new(fitted.origin.x.0 as CGFloat, fitted.origin.y.0 as CGFloat),
            CGSize::new(
                fitted.size.width.0 as CGFloat,
                fitted.size.height.0 as CGFloat,
            ),
        );
        // SAFETY: immutable Core Animation constants.
        let filter = unsafe {
            if self.rendering.is_pixelated() {
                kCAFilterNearest
            } else {
                kCAFilterLinear
            }
        };
        picture.setMagnificationFilter(filter);
        if let Some(mask) = self.tint.as_ref().and_then(|(_, t)| t.mask()) {
            mask.setMagnificationFilter(filter);
        }
        picture.setFrame(frame);
        if let Some((_, tint)) = &self.tint {
            let inner = CGRect::new(CGPoint::new(0.0, 0.0), frame.size);
            tint.setFrame(inner);
            if let Some(mask) = tint.mask() {
                mask.setFrame(inner);
            }
        }
    }

    /// Shows the image in a single color (`tintColor`), or as is.
    fn set_tint(&mut self, tint: Option<Color>) {
        let Some(layer) = self.picture.clone() else {
            return;
        };
        match (tint, self.tint.clone()) {
            (Some(color), Some((current, t))) => {
                if color != current {
                    t.setBackgroundColor(cg_color(color).as_deref());
                    self.tint = Some((color, t));
                }
            }
            (Some(color), None) => {
                let t = CALayer::new();
                t.setBackgroundColor(cg_color(color).as_deref());
                let mask = CALayer::new();
                // SAFETY: an immutable Core Animation constant.
                mask.setContentsGravity(unsafe { kCAGravityResize });
                // SAFETY: a fresh mask layer owned by the tint layer.
                unsafe { t.setMask(Some(&mask)) };
                layer.addSublayer(&t);
                self.tint = Some((color, t));
                self.show_contents();
            }
            (None, Some((_, t))) => {
                t.removeFromSuperlayer();
                self.tint = None;
                self.show_contents();
            }
            (None, None) => {}
        }
    }

    /// Sets the background color: the fill layer's if there is one.
    ///
    /// Always on layers: UIKit paints `UIView.backgroundColor` into the
    /// contents of views with `drawRect:` (text), where corners cannot round it.
    pub(crate) fn set_background(&self, view: &UIView, color: Color) {
        match &self.fill {
            Some(fill) => quiet(|| fill.setFillColor(cg_color(color).as_deref())),
            None => view.layer().setBackgroundColor(cg_color(color).as_deref()),
        }
    }

    /// Sets the color of every border side (an animated `borderColor`) on
    /// the layers [`Decor::apply`] made for the borders.
    pub(crate) fn set_border_color(&self, view: &UIView, color: Color) {
        let cg = cg_color(color);
        quiet(|| {
            if let Some(s) = &self.stroke {
                s.setStrokeColor(cg.as_deref());
            }
            for r in &self.ring {
                r.setFillColor(cg.as_deref());
            }
            let layer = self
                .content
                .as_ref()
                .map_or_else(|| view.layer(), |c| c.layer());
            if layer.borderWidth() > 0.0 {
                layer.setBorderColor(cg.as_deref());
            }
        });
    }

    /// A shared element's move (`run`, a number of its own) starts
    /// (`Some`) or ends: the next shaping ([`Decor::apply`]) clips the
    /// children, and holds them in the content view to scale them, or goes
    /// back to the view's own `overflow`.
    pub(crate) fn follow(&mut self, resize: Option<SharedResize>, run: u64) {
        self.follow = resize;
        self.follows = run;
    }

    /// The move `run` ended: true (and it no longer follows) unless a later
    /// frame already took over ([`Decor::follow`]).
    pub(crate) fn follow_ended(&mut self, run: u64) -> bool {
        let ended = self.follow.is_some() && self.follows == run;
        if ended {
            self.follow = None;
        }
        ended
    }

    /// Whether a shared element's move is running ([`Decor::follow`]).
    pub(crate) fn following(&self) -> bool {
        self.follow.is_some()
    }

    /// Scales the children of a shared element's move from `from` to `to`
    /// (their scale and where their top left corner goes) on the timing of
    /// the view's own frame animation, which keeps the scale in step with
    /// the bounds. Both ends are linear in the bounds' size, as is what
    /// that animation interpolates. Nothing unless they are held in the
    /// content view ([`Decor::follow`]).
    pub(crate) fn scale_content(
        &self,
        view: &UIView,
        from: Option<(f32, Point<Points>)>,
        to: Option<(f32, Point<Points>)>,
    ) {
        let Some(content) = &self.content else { return };
        let layer = content.layer();
        if from == to {
            quiet(|| layer.setSublayerTransform(content_transform(to)));
            return;
        }
        let key = ns_string!("sublayerTransform");
        let timing = frame_animation(&view.layer());
        let from = quiet(|| {
            layer.setSublayerTransform(content_transform(from));
            crate::interaction::value(&layer, key)
        });
        quiet(|| layer.setSublayerTransform(content_transform(to)));
        let (Some(timing), Some(from), Some(to)) =
            (timing, from, crate::interaction::value(&layer, key))
        else {
            return;
        };
        // SAFETY: CAAnimation conforms to NSCopying; the copy is ours.
        let a: Retained<CABasicAnimation> = unsafe { msg_send![&*timing, copy] };
        a.setKeyPath(Some(key));
        // SAFETY: values of the property this animation drives; no
        // delegate (UIKit's own is told when the view's animation ends).
        unsafe {
            a.setFromValue(Some(&from));
            a.setToValue(Some(&to));
            a.setDelegate(None);
        }
        a.setAdditive(false);
        a.setRemovedOnCompletion(true);
        layer.addAnimation_forKey(&a, Some(key));
    }

    /// Shapes `view` after `style` at its current size. `background` is the
    /// current (possibly animated) background.
    pub(crate) fn apply(
        &mut self,
        view: &UIView,
        kind: Kind,
        style: &ViewStyle,
        background: Color,
        mtm: MainThreadMarker,
    ) {
        quiet(|| self.apply_quietly(view, kind, style, background, mtm));
    }

    pub(crate) fn transition_keys(
        &self,
        visit: &mut impl FnMut(u8, &CALayer, &[&'static NSString]),
    ) {
        use nsh_core::TransitionProps as P;
        if let Some(fill) = &self.fill {
            visit(P::COLORS, fill, &[ns_string!("fillColor")]);
            visit(P::SHAPE, fill, &[ns_string!("path")]);
        }
        if let Some(stroke) = &self.stroke {
            visit(P::COLORS, stroke, &[ns_string!("strokeColor")]);
            visit(
                P::SHAPE,
                stroke,
                &[ns_string!("path"), ns_string!("lineWidth")],
            );
        }
        for ring in &self.ring {
            visit(P::COLORS, ring, &[ns_string!("fillColor")]);
            visit(P::SHAPE, ring, &[ns_string!("path")]);
        }
        if let Some(content) = &self.content {
            let layer = content.layer();
            visit(P::COLORS, &layer, &[ns_string!("borderColor")]);
            visit(
                P::SHAPE,
                &layer,
                &[ns_string!("cornerRadius"), ns_string!("borderWidth")],
            );
        }
        if let Some(mask) = &self.mask {
            visit(P::SHAPE, mask, &[ns_string!("path")]);
        }
        if let Some(image) = &self.image {
            visit(P::SHAPE, image, &[ns_string!("cornerRadius")]);
        }
        self.visual.transition_keys(visit);
    }

    /// Like [`Decor::apply`] once `view` was resized in a UIKit animation
    /// (a layout animation). UIKit moves the view's own layer only: the
    /// extra layers drawn at its size (shadows, gradients, shapes, masks,
    /// the content view) would take the new size at once while the view
    /// grows into it, so a shadow's or a border's edge would show where the
    /// view ends up, not where it is. They move from what they show now to
    /// their new geometry on the view's own animation's timing (its curve
    /// or spring, duration and delay), so they stay on its edges.
    pub(crate) fn apply_along(
        &mut self,
        view: &UIView,
        kind: Kind,
        style: &ViewStyle,
        background: Color,
        mtm: MainThreadMarker,
    ) {
        let layer = view.layer();
        let Some(timing) = frame_animation(&layer) else {
            self.apply(view, kind, style, background, mtm);
            return;
        };
        let before = self.sized_values(view, &layer);
        self.apply(view, kind, style, background, mtm);
        for (l, key, from) in before {
            let Some(to) = crate::interaction::value(&l, key) else {
                continue;
            };
            // SAFETY: `isEqual:` of NSObject.
            let same: bool = unsafe { msg_send![&*from, isEqual: &*to] };
            if same {
                continue;
            }
            // SAFETY: CAAnimation conforms to NSCopying; the copy is ours.
            let a: Retained<CABasicAnimation> = unsafe { msg_send![&*timing, copy] };
            a.setKeyPath(Some(key));
            // SAFETY: values of the property this animation drives; no
            // delegate (UIKit's own is told when the view's animation ends).
            unsafe {
                a.setFromValue(Some(&from));
                a.setToValue(Some(&to));
                a.setDelegate(None);
            }
            // UIKit's frame animations add an offset to the model value;
            // these run from one value to the other.
            a.setAdditive(false);
            // The view keeps its speed as UIKit's spring interrupts another,
            // which still adds to it; these replace theirs, so they take the
            // speed over. Not one with a begin time: they stood still through
            // its delay, or it joins the keyboard's motion under way
            // (`KeyboardMotion::aligned`), where a speed would count from
            // back when that began.
            if let Some(spring) = a.downcast_ref::<CASpringAnimation>()
                && spring.beginTime() == 0.0
            {
                spring.setInitialVelocity(crate::spring::carried(&l, key, &from, &to));
            }
            a.setRemovedOnCompletion(true);
            l.addAnimation_forKey(&a, Some(key));
        }
    }

    /// The values the layers drawn at the view's size show now, by layer
    /// and key: those a running animation shows, else the model's.
    fn sized_values(
        &self,
        view: &UIView,
        layer: &CALayer,
    ) -> Vec<(Retained<CALayer>, &'static NSString, Retained<AnyObject>)> {
        let own: Vec<&UIView> = [
            self.content.as_deref(),
            self.effect.as_deref(),
            self.glass.as_deref(),
            self.visual.backdrop_view(),
        ]
        .into_iter()
        .flatten()
        .collect();
        let mut layers = Vec::new();
        let mut pending = vec![layer.retain()];
        // Inside the glass's content view, which is UIKit's: the walk
        // does not pass through it.
        if let Some(glass) = &self.glass {
            layers.push(glass.layer());
            pending.push(glass.layer());
        }
        while let Some(l) = pending.pop() {
            let mask = l.mask();
            // SAFETY: a plain getter; the array is a copy.
            let subs = unsafe { l.sublayers() };
            for s in mask.into_iter().chain(subs.iter().flat_map(|s| s.iter())) {
                // A child view's layer has its own frame (and its own
                // decoration); views of the decoration move with it.
                // SAFETY: a plain getter.
                let delegate: Option<Retained<AnyObject>> = unsafe { msg_send![&*s, delegate] };
                if delegate
                    .and_then(|d| d.downcast::<UIView>().ok())
                    .is_some_and(|v| !own.iter().any(|o| std::ptr::eq(*o, &*v)))
                {
                    continue;
                }
                layers.push(s.clone());
                pending.push(s);
            }
        }
        let mut values = Vec::new();
        // The view's own layer: UIKit moves its frame; its radius is
        // clamped to the size.
        if let Some(v) = shown(layer, ns_string!("cornerRadius")) {
            values.push((layer.retain(), ns_string!("cornerRadius"), v));
        }
        for l in layers {
            // An owned scroll mask's position tracks `bounds.origin` (and its
            // animation) in `NshScrollView::sync_mask`, never resize layout.
            let skip_position = crate::native_view::owns_scroll_mask(view, &l);
            for key in sized_keys() {
                if skip_position && key == ns_string!("position") {
                    continue;
                }
                if let Some(v) = shown(&l, key) {
                    values.push((l.clone(), key, v));
                }
            }
        }
        values
    }

    fn apply_quietly(
        &mut self,
        view: &UIView,
        kind: Kind,
        style: &ViewStyle,
        background: Color,
        mtm: MainThreadMarker,
    ) {
        let layer = view.layer();
        // A shared element's move clips its children to its moving bounds.
        let clipped;
        let style = match self.follow {
            Some(_) if !style.overflow_hidden => {
                let mut s = style.clone();
                s.overflow_hidden = true;
                clipped = s;
                &clipped
            }
            _ => style,
        };
        // Interactive glass holds the children and the paint behind them;
        // it clips them to its shape, so the view itself does not clip (a
        // press swells the glass past the view's bounds).
        let glass = kind == Kind::View && crate::visual::hosts_glass(style);
        self.set_glass(view, glass, mtm);
        let paint = self
            .glass
            .as_ref()
            .map_or_else(|| layer.clone(), |g| g.layer());
        let bounds = view.bounds();
        let (w, h) = (bounds.size.width as f32, bounds.size.height as f32);
        let local = CGRect::new(CGPoint::ZERO, bounds.size);
        // Scaling all radii by one factor keeps shared radii shared, so the
        // layer's own (self-clamping) radius needs no size: views without
        // paths are not reshaped on resize.
        let raw = style.radii();
        let radii = raw.fit(size(px(w), px(h)));
        let borders = &style.borders;
        // Sides that differ are drawn as colored rings; equal sides by the
        // layer's border or a stroke.
        let uniform = borders
            .uniform()
            .map(|(w, c)| (w.0, c))
            .filter(|_| borders.is_visible());
        let ring = uniform.is_none() && borders.is_visible();
        let border = uniform.is_some();
        let dashed = borders.style != BorderStyle::Solid;

        // Corners sharing one radius are drawn by the layer itself. Scroll
        // views always do so (their sublayers scroll): the largest radius
        // stands in for the others.
        let shared = raw.shared().map(|r| r.0).or_else(|| {
            (kind == Kind::Scroll).then(|| raw.to_array().into_iter().fold(0.0, |m, r| r.0.max(m)))
        });
        let corners = corner_mask(&raw);
        let outside = crate::visual::draws_outside(style);
        // A clip path's mask takes the view's own layer, so the children
        // clip in the content view.
        // So does the scale of a shared element's move: the view's own
        // sublayers (its paint) stay unscaled.
        let scaling = self.follow == Some(SharedResize::Scale);
        let content = kind == Kind::View
            && !glass
            && style.overflow_hidden
            && (outside || style.clip_path().is_some() || scaling);

        // Text draws into the layer's own contents, below every sublayer: it
        // cannot have a fill layer, so its odd corners clip it instead.
        let border_behind = kind == Kind::View && !style.overflow_hidden;
        let stroke = border && (shared.is_none() || border_behind || dashed);
        // Core Animation's continuous corners differ slightly from the
        // shared outline (`nsh_core::shape`): a stroke drawn along the latter
        // gets its background from the same outline, so none shows outside.
        // A backdrop blur is a subview, above the layer's own background:
        // the background moves to a fill layer above the blur.
        let fill = (shared.is_none()
            || (raw.continuous && stroke)
            || glass
            || crate::visual::has_backdrop(style))
            && kind != Kind::Text;
        let mask = shared.is_none() && (style.overflow_hidden || kind == Kind::Text) && !content;

        self.sized = kind == Kind::Image
            || shared.is_none()
            || content
            || stroke
            || ring
            || style.effects.is_some()
            || glass
            || style.glass_effect != nsh_core::GlassEffect::None
            || style.outline.is_visible();

        // Corners of the layer itself. Core Animation draws nothing for a
        // radius over half the short side (`rounded-full` is 9999): clamp
        // it, and do so again when the size changes.
        let half = w.min(h) / 2.0;
        let r = match shared {
            Some(r) if w > 0.0 && h > 0.0 => r.min(half),
            Some(r) => r,
            None => 0.0,
        } as CGFloat;
        if shared.is_some_and(|r| r > 0.0 && (w == 0.0 || r >= half)) {
            self.sized = true;
        }
        set_corners(&layer, r, corners, raw.continuous);

        // A scroll view's sublayers scroll with its content: viewport-fixed
        // decorations go into back / front overlays that `NshScrollView` keeps
        // at its viewport. Inset shadows stay below content, as on a view.
        let effects = style.effects.as_deref();
        let has_inset =
            effects.is_some_and(|e| e.box_shadows.iter().any(|s| s.inset && s.is_visible()));
        let has_grad =
            effects.is_some_and(|e| !e.background_clip_text && !e.background_images.is_empty());
        let back_needed = kind == Kind::Scroll && (fill || has_inset || has_grad);
        let front_needed = kind == Kind::Scroll
            && (stroke
                || ring
                || crate::visual::filter_brightness(style) < 1.0
                || style.outline.is_visible());
        let sync_overlay = |slot: &mut Option<Retained<CALayer>>, needed: bool, z: CGFloat| match (
            needed,
            slot.is_some(),
        ) {
            (true, false) => {
                let o = CALayer::new();
                o.setAnchorPoint(CGPoint::ZERO);
                o.setZPosition(z);
                layer.addSublayer(&o);
                *slot = Some(o);
            }
            (false, true) => {
                if let Some(o) = slot.take() {
                    o.removeFromSuperlayer();
                }
            }
            _ => {}
        };
        sync_overlay(&mut self.back_overlay, back_needed, BEHIND);
        sync_overlay(&mut self.front_overlay, front_needed, IN_FRONT);

        // Background.
        let fill_paint = self.back_overlay.clone().unwrap_or_else(|| paint.clone());
        match (fill, &self.fill) {
            (true, None) => {
                let f = CAShapeLayer::new();
                f.setZPosition(BEHIND);
                fill_paint.insertSublayer_atIndex(&f, 0);
                self.fill = Some(f);
                layer.setBackgroundColor(None);
            }
            (false, Some(f)) => {
                f.removeFromSuperlayer();
                self.fill = None;
            }
            _ => {}
        }
        if let Some(f) = &self.fill {
            crate::visual::ensure_parent(&fill_paint, f);
            f.setFrame(local);
            f.setPath(Some(&rounded(local, radii)));
        }
        self.set_background(view, background);

        // Border: a stroke behind the children or for odd corners, else the
        // layer's own (on the content view when there is one, so the
        // children do not cover it).
        let border_paint = self.front_overlay.clone().unwrap_or_else(|| paint.clone());

        match (stroke, &self.stroke) {
            (true, None) => {
                let s = CAShapeLayer::new();
                s.setFillColor(None);
                border_paint.addSublayer(&s);
                self.stroke = Some(s);
            }
            (false, Some(s)) => {
                s.removeFromSuperlayer();
                self.stroke = None;
            }
            _ => {}
        }
        let (bw, bc) = uniform.unwrap_or((0.0, Color::TRANSPARENT));
        if let Some(s) = &self.stroke {
            crate::visual::ensure_parent(&border_paint, s);
            s.setZPosition(if border_behind {
                BORDER_BEHIND
            } else {
                IN_FRONT
            });
            let half = (bw / 2.0) as CGFloat;
            s.setFrame(local);
            s.setPath(Some(&rounded(
                inset(local, half),
                radii.inset(px(bw / 2.0)),
            )));
            s.setLineWidth(bw as CGFloat);
            s.setStrokeColor(cg_color(bc).as_deref());
            let w = bw as f64;
            let pattern: Option<Retained<NSArray<NSNumber>>> = match borders.style {
                BorderStyle::Solid => None,
                BorderStyle::Dashed => Some(NSArray::from_retained_slice(&[
                    NSNumber::new_f64(w * 3.0),
                    NSNumber::new_f64(w * 3.0),
                ])),
                // Zero-length dashes with round caps draw dots.
                BorderStyle::Dotted => Some(NSArray::from_retained_slice(&[
                    NSNumber::new_f64(0.0),
                    NSNumber::new_f64(w * 2.0),
                ])),
            };
            s.setLineDashPattern(pattern.as_deref());
            // SAFETY: immutable Core Animation constants.
            s.setLineCap(unsafe {
                if borders.style == BorderStyle::Dotted {
                    kCALineCapRound
                } else {
                    objc2_quartz_core::kCALineCapButt
                }
            });
        }
        self.set_ring(
            border_paint.as_ref(),
            ring.then_some(borders),
            local,
            radii,
            border_behind,
        );
        let ca_border = border && !stroke;
        let (width, color) = if ca_border {
            (bw as CGFloat, cg_color(bc))
        } else {
            (0.0, None)
        };

        // Children in a content view: it clips, the view draws outside.
        self.set_content(view, content, mtm);
        let border_layer = match &self.content {
            Some(c) => {
                layer.setBorderWidth(0.0);
                c.setFrame(local);
                let cl = c.layer();
                set_corners(&cl, r, corners, raw.continuous);
                match shared {
                    Some(_) => {
                        cl.setMasksToBounds(true);
                        // SAFETY: clearing the mask.
                        unsafe { cl.setMask(None) };
                    }
                    None => {
                        cl.setMasksToBounds(false);
                        let m = shape_mask(&mut self.mask, local, radii);
                        // SAFETY: a mask layer owned by this decoration.
                        unsafe { cl.setMask(Some(&m)) };
                    }
                }
                cl
            }
            None => layer.clone(),
        };
        border_layer.setBorderWidth(width);
        border_layer.setBorderColor(color.as_deref());

        // Clipping of the view's own layer.
        if self.content.is_none() {
            let clips =
                kind == Kind::Scroll || (style.overflow_hidden && shared.is_some() && !glass);
            layer.setMasksToBounds(clips);
            if mask {
                let m = shape_mask(&mut self.mask, local, radii);
                // SAFETY: a mask layer owned by this decoration.
                unsafe { layer.setMask(Some(&m)) };
            } else if let Some(prev) = self.mask.take()
                && layer.mask().is_some_and(|m| std::ptr::eq(&*m, &**prev))
            {
                // SAFETY: clearing the corner mask owned by this decoration.
                unsafe { layer.setMask(None) };
            }
        } else {
            layer.setMasksToBounds(false);
            // SAFETY: clearing the mask (the content view clips).
            unsafe { layer.setMask(None) };
        }

        // Image content follows the view's shape.
        self.set_tint(style.tint_color.filter(|_| kind == Kind::Image));
        if let Some(image) = &self.image {
            image.setFrame(local);
            // In the same transaction as the image layer's frame.
            self.fit_contents();
            set_corners(image, r, corners, raw.continuous);
            if shared.is_some() {
                // SAFETY: clearing the mask.
                unsafe { image.setMask(None) };
            } else {
                let m = CAShapeLayer::new();
                m.setPath(Some(&rounded(local, radii)));
                // SAFETY: a fresh mask layer, owned by the image layer.
                unsafe { image.setMask(Some(&m)) };
            }
            if image.superlayer().is_none() {
                layer.addSublayer(image);
            }
        }

        if let Some((x, y, blur, color)) = crate::visual::drop_shadow(style) {
            // `drop-shadow()`: follows the content's shape (no path).
            layer.setShadowColor(cg_color(Color(color.0 | 0xff)).as_deref());
            layer.setShadowOpacity((color.0 & 0xff) as f32 / 255.0);
            layer.setShadowOffset(CGSize::new(x as CGFloat, y as CGFloat));
            layer.setShadowRadius(blur as CGFloat / 2.0);
            layer.setShadowPath(None);
        } else {
            layer.setShadowOpacity(0.0);
            layer.setShadowPath(None);
        }
        self.visual.apply(
            view,
            self.glass.as_deref(),
            style,
            local,
            radii,
            self.back_overlay.as_deref(),
            self.front_overlay.as_deref(),
            kind,
            mtm,
        );
        if kind == Kind::Scroll {
            let backdrop = self.visual.backdrop_view().map(|v| v.layer());
            crate::native_view::set_viewport_layers(
                view,
                self.front_overlay.as_deref(),
                self.back_overlay.as_deref(),
                backdrop.as_deref(),
            );
        }
    }

    /// Draws borders with differing sides: the ring between the outer and
    /// the inner edge, one layer per color, masked to its sides' parts of
    /// the box (`nsh_platform_apple::border_parts`).
    fn set_ring(
        &mut self,
        layer: &CALayer,
        borders: Option<&Borders>,
        local: CGRect,
        radii: CornerRadii,
        behind: bool,
    ) {
        let Some(b) = borders else {
            for r in self.ring.drain(..) {
                r.removeFromSuperlayer();
            }
            return;
        };
        let [top, right, bottom, left] = b.widths.to_array().map(|w| w.0 as CGFloat);
        let ring = ring_path(local, radii, [top, right, bottom, left]);
        let same_color = b.colors.iter().all(|&c| c == b.colors[0]);
        let count = if same_color { 1 } else { 4 };
        while self.ring.len() > count {
            if let Some(r) = self.ring.pop() {
                r.removeFromSuperlayer();
            }
        }
        while self.ring.len() < count {
            let r = CAShapeLayer::new();
            // SAFETY: an immutable Core Animation constant.
            r.setFillRule(unsafe { kCAFillRuleEvenOdd });
            layer.addSublayer(&r);
            self.ring.push(r);
        }
        let (w, h) = (local.size.width, local.size.height);
        let widths = [top, right, bottom, left];
        for (i, r) in self.ring.iter().enumerate() {
            r.setZPosition(if behind { BORDER_BEHIND } else { IN_FRONT });
            r.setFrame(local);
            r.setPath(Some(&ring));
            r.setFillColor(cg_color(b.colors[i]).as_deref());
            if count == 1 {
                r.setHidden(false);
                // SAFETY: clearing the mask.
                unsafe { r.setMask(None) };
                continue;
            }
            // The sides of one color share the layer of the first: no seam
            // where they meet.
            let color = b.colors[i];
            let first = (0..i).all(|k| b.colors[k] != color);
            r.setHidden(!first);
            if !first {
                continue;
            }
            let sides = (i..4).filter(|&j| b.colors[j] == color);
            let path = parts_path(w, h, widths, sides);
            let mask = CAShapeLayer::new();
            mask.setFrame(local);
            mask.setPath(Some(&path));
            // SAFETY: a fresh mask layer owned by the ring layer.
            unsafe { r.setMask(Some(&mask)) };
        }
    }

    /// Moves the children into (or back out of) the content view.
    fn set_content(&mut self, view: &UIView, wanted: bool, mtm: MainThreadMarker) {
        let view = self.glass.as_deref().unwrap_or(view);
        match (wanted, &self.content) {
            (true, None) => {
                let content = UIView::new(mtm);
                // Its sublayer transform ([`Decor::scale_content`]) is then
                // about its top left corner, which stays put as it resizes.
                content.layer().setAnchorPoint(CGPoint::ZERO);
                let children = view.subviews();
                view.addSubview(&content);
                // The backdrop blur is the view's own, below its background:
                // in the content view it would cover the background.
                let backdrop = self.visual.backdrop_view();
                for child in children.iter() {
                    if !backdrop.is_some_and(|b| std::ptr::eq(b, &*child)) {
                        content.addSubview(&child);
                    }
                }
                self.content = Some(content);
            }
            (false, Some(content)) => {
                for child in content.subviews().iter() {
                    view.insertSubview_belowSubview(&child, content);
                }
                content.removeFromSuperview();
                self.content = None;
            }
            _ => {}
        }
    }

    /// Moves the children, and the paint behind them, into (or back out of)
    /// the view interactive glass holds them in. The visual places that view
    /// in the glass's content view (`Visual::apply`); until then it is a
    /// subview of `view`, so the children never leave the window (that
    /// would end a focused input's editing).
    fn set_glass(&mut self, view: &UIView, wanted: bool, mtm: MainThreadMarker) {
        match (wanted, &self.glass) {
            (true, None) => {
                let glass = UIView::new(mtm);
                glass.setFrame(view.bounds());
                let children = view.subviews();
                view.addSubview(&glass);
                let backdrop = self.visual.backdrop_view();
                for child in children.iter() {
                    if !backdrop.is_some_and(|b| std::ptr::eq(b, &*child)) {
                        glass.addSubview(&child);
                    }
                }
                move_paint(&view.layer(), &glass.layer());
                self.glass = Some(glass);
            }
            (false, Some(glass)) => {
                for child in glass.subviews().iter() {
                    view.addSubview(&child);
                }
                move_paint(&glass.layer(), &view.layer());
                glass.removeFromSuperview();
                self.glass = None;
            }
            _ => return,
        }
        // Its hit test takes the holder for the view itself.
        if let Some(native) = view.downcast_ref::<crate::native_view::NshView>() {
            native.set_glass(self.glass.clone());
        }
    }
}

/// Moves the paint between the background and the borders in front (fills,
/// borders, gradients, inset shadows) from `from` to `to`, leaving the
/// layers of views, the shadows and the backdrop below, and the outline and
/// veil above.
fn move_paint(from: &CALayer, to: &CALayer) {
    // SAFETY: a plain getter. Core Animation may answer its own array,
    // which moving a layer changes: copied before any moves.
    let Some(layers) = (unsafe { from.sublayers() }).map(|ls| ls.to_vec()) else {
        return;
    };
    let mut below = 0;
    for l in layers {
        // SAFETY: a plain getter.
        let delegate: Option<Retained<AnyObject>> = unsafe { msg_send![&*l, delegate] };
        let of_view = delegate.is_some_and(|d| d.downcast::<UIView>().is_ok());
        if !of_view && (BEHIND..=IN_FRONT).contains(&l.zPosition()) {
            to.insertSublayer_atIndex(&l, below);
            below += 1;
        }
    }
}

/// Sets a standalone layer's frame without an implicit animation.
pub(crate) fn quiet_frame(layer: &CALayer, frame: CGRect) {
    quiet(|| layer.setFrame(frame));
}

/// What a resize changes in the layers drawn at a view's size: their
/// frames, the shapes they draw, a radius clamped to the size and a
/// gradient's ends (an angle's ends depend on the aspect ratio).
fn sized_keys() -> [&'static NSString; 7] {
    [
        ns_string!("bounds"),
        ns_string!("position"),
        ns_string!("path"),
        ns_string!("shadowPath"),
        ns_string!("cornerRadius"),
        ns_string!("startPoint"),
        ns_string!("endPoint"),
    ]
}

/// What `layer` shows for `key`: a running animation's value, else the
/// model's (`None`: a key the layer does not have).
fn shown(layer: &CALayer, key: &NSString) -> Option<Retained<AnyObject>> {
    // SAFETY: a plain getter.
    let running = unsafe { layer.animationForKey(key) }.is_some();
    // SAFETY: the presentation copy is only read.
    let presented = running
        .then(|| unsafe { layer.presentationLayer() })
        .flatten();
    crate::interaction::value(presented.as_deref().unwrap_or(layer), key)
}

/// The animation UIKit just gave `layer`'s frame: its timing is what the
/// layers drawn at the view's size move with. An interrupted one runs on
/// beside it, and UIKit lists the newer one first, so they are told apart by
/// when they were added ([`dated_back`]) or else begin: one just added has no
/// begin time until it is committed.
fn frame_animation(layer: &CALayer) -> Option<Retained<CABasicAnimation>> {
    let since = |a: &CABasicAnimation| {
        // SAFETY: an animation answers `nil` for a key it does not know.
        let added: Option<Retained<AnyObject>> = unsafe { msg_send![a, valueForKey: added_key()] };
        let added = added.and_then(|v| v.downcast::<NSNumber>().ok());
        match (added, a.beginTime()) {
            (Some(added), _) => added.as_f64(),
            (None, 0.0) => f64::INFINITY,
            (None, begin) => begin,
        }
    };
    let keys = layer.animationKeys()?.to_vec();
    let frames = keys.iter().filter_map(|key| {
        if !(key.hasPrefix(ns_string!("bounds")) || key.hasPrefix(ns_string!("position"))) {
            return None;
        }
        // SAFETY: a plain getter.
        let a = unsafe { layer.animationForKey(key) }?;
        a.downcast::<CABasicAnimation>().ok()
    });
    frames.reduce(|newest, a| {
        if since(&a) > since(&newest) {
            a
        } else {
            newest
        }
    })
}

/// Lets `animation`, added to a layer at `now`, begin at `begin` before that
/// (both in the layer's time), and still count as the newest of its frame's.
pub(crate) fn dated_back(animation: &CAAnimation, begin: f64, now: f64) {
    animation.setBeginTime(begin);
    let now = NSNumber::new_f64(now);
    // SAFETY: Core Animation keeps a value of any key with an animation.
    unsafe {
        let _: () = msg_send![animation, setValue: &*now, forKey: added_key()];
    }
}

/// The key [`dated_back`] notes the time under.
fn added_key() -> &'static NSString {
    ns_string!("nshAdded")
}

/// `p ↦ k·p + at`, a scale of the children of a shared element's move
/// ([`Decor::scale_content`]); the identity for `None`.
fn content_transform(scale: Option<(f32, Point<Points>)>) -> CATransform3D {
    let (k, x, y) = scale.map_or((1.0, 0.0, 0.0), |(k, at)| (k, at.x.0, at.y.0));
    let (k, x, y) = (k as CGFloat, x as CGFloat, y as CGFloat);
    CATransform3D {
        m11: k,
        m12: 0.0,
        m13: 0.0,
        m14: 0.0,
        m21: 0.0,
        m22: k,
        m23: 0.0,
        m24: 0.0,
        m31: 0.0,
        m32: 0.0,
        m33: 1.0,
        m34: 0.0,
        m41: x,
        m42: y,
        m43: 0.0,
        m44: 1.0,
    }
}

/// Runs `f` without Core Animation's implicit animations (standalone
/// layers animate every property change for 0.25s by default).
pub(crate) fn quiet<R>(f: impl FnOnce() -> R) -> R {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    let result = f();
    CATransaction::commit();
    result
}

/// Frames `layer` over a box of `bounds` shown at `scale` and clips it to
/// the rounded box of `style`, as a background is: the layer a shader
/// ([`crate::shader`]) or a GPU view ([`crate::gpu`]) shows its frames in
/// under the children. `mask` holds the shape of corners of different
/// radii.
pub(crate) fn clip_to_box(
    layer: &CALayer,
    mask: &mut Option<Retained<CAShapeLayer>>,
    bounds: CGSize,
    style: &ViewStyle,
    scale: CGFloat,
) {
    let local = CGRect::new(CGPoint::ZERO, bounds);
    let (w, h) = (bounds.width as f32, bounds.height as f32);
    let raw = style.radii();
    quiet(|| {
        layer.setFrame(local);
        layer.setContentsScale(scale);
        match raw.shared() {
            // One radius: the layer's own corners clip it.
            Some(r) => {
                let half = w.min(h).max(0.0) / 2.0;
                let r = if w > 0.0 && h > 0.0 {
                    r.0.min(half)
                } else {
                    r.0
                };
                set_corners(layer, r as CGFloat, corner_mask(&raw), raw.continuous);
                layer.setMasksToBounds(true);
                // SAFETY: clearing the mask.
                unsafe { layer.setMask(None) };
                *mask = None;
            }
            // Different radii: a shape of them.
            None => {
                set_corners(layer, 0.0, corner_mask(&raw), raw.continuous);
                layer.setMasksToBounds(false);
                let shape = shape_mask(mask, local, raw.fit(size(px(w), px(h))));
                // SAFETY: a mask layer owned by the caller's `mask`.
                unsafe { layer.setMask(Some(&shape)) };
            }
        }
    });
}

fn shape_mask(
    slot: &mut Option<Retained<CAShapeLayer>>,
    rect: CGRect,
    radii: CornerRadii,
) -> Retained<CAShapeLayer> {
    let mask = slot.get_or_insert_with(CAShapeLayer::new).clone();
    mask.setFrame(rect);
    mask.setPath(Some(&rounded(rect, radii)));
    mask
}

/// The corners a shared radius applies to (UIKit layers are y-down: min Y is
/// the top).
pub(crate) fn corner_mask(radii: &CornerRadii) -> CACornerMask {
    let all = [
        (radii.top_left, CACornerMask::LayerMinXMinYCorner),
        (radii.top_right, CACornerMask::LayerMaxXMinYCorner),
        (radii.bottom_right, CACornerMask::LayerMaxXMaxYCorner),
        (radii.bottom_left, CACornerMask::LayerMinXMaxYCorner),
    ];
    let rounded = all
        .iter()
        .filter(|(r, _)| r.0 > 0.0)
        .fold(CACornerMask::empty(), |m, &(_, c)| m | c);
    if rounded.is_empty() {
        CACornerMask::all()
    } else {
        rounded
    }
}

pub(crate) fn inset(rect: CGRect, d: CGFloat) -> CGRect {
    CGRect::new(
        CGPoint::new(rect.origin.x + d, rect.origin.y + d),
        CGSize::new(
            (rect.size.width - 2.0 * d).max(0.0),
            (rect.size.height - 2.0 * d).max(0.0),
        ),
    )
}

/// The area between the outer edge (corners `radii`) and the inner edge of
/// borders `[top, right, bottom, left]` wide, for an even-odd fill. Inner
/// corners are elliptical where the adjacent sides differ.
fn ring_path(rect: CGRect, radii: CornerRadii, widths: [CGFloat; 4]) -> CFRetained<CGMutablePath> {
    let path = rounded(rect, radii);
    let [top, right, bottom, left] = widths;
    let inner = CGRect::new(
        CGPoint::new(rect.origin.x + left, rect.origin.y + top),
        CGSize::new(
            rect.size.width - left - right,
            rect.size.height - top - bottom,
        ),
    );
    if inner.size.width <= 0.0 || inner.size.height <= 0.0 {
        return path;
    }
    let [tl, tr, br, bl] = radii.to_array().map(|r| r.0 as CGFloat);
    // (horizontal, vertical) radii of each inner corner.
    let corner = |r: CGFloat, h: CGFloat, v: CGFloat| ((r - h).max(0.0), (r - v).max(0.0));
    let corners = [
        corner(tl, left, top),
        corner(tr, right, top),
        corner(br, right, bottom),
        corner(bl, left, bottom),
    ];
    add_outline(&path, inner, corners, radii.continuous, false);
    path
}

/// Corner radii of `layer` as Core Animation draws them (uniform radius,
/// masked corners, and continuous vs circular curve).
fn layer_radii(layer: &CALayer) -> CornerRadii {
    let r = px(layer.cornerRadius() as f32);
    let masked = layer.maskedCorners();
    let at = |corner: CACornerMask| if masked.contains(corner) { r } else { px(0.0) };
    CornerRadii {
        top_left: at(CACornerMask::LayerMinXMinYCorner),
        top_right: at(CACornerMask::LayerMaxXMinYCorner),
        bottom_right: at(CACornerMask::LayerMaxXMaxYCorner),
        bottom_left: at(CACornerMask::LayerMinXMaxYCorner),
        // SAFETY: an immutable Core Animation constant.
        continuous: *layer.cornerCurve() == *unsafe { kCACornerCurveContinuous },
    }
}

/// Temporary border swap for a `UIContextMenuInteraction` preview lift.
///
/// On iOS 26.1 (`_UIMagicMorphView`) and iOS 27.0 (`AnimationKit.MagicMorphLayer`),
/// UIKit copies the target view layer's own `borderWidth`/`borderColor` onto an
/// unrounded, unmasked layer during lift, rendering square hairline corners
/// around rounded previews. Moving that border onto a child `CAShapeLayer` for
/// the lift keeps `borderWidth` at `0` on the target layer without adding layer
/// or resize overhead to views outside context menus.
pub(crate) struct PreviewBorder {
    view: objc2::rc::Weak<UIView>,
    stroke: Retained<CAShapeLayer>,
    width: CGFloat,
    color: Option<Retained<objc2_core_graphics::CGColor>>,
}

impl PreviewBorder {
    /// Moves `view.layer()`'s rounded border onto a temporary `CAShapeLayer`
    /// stroke above normal subviews. Returns `None` for scroll views, square
    /// views, or views whose border is already drawn as a stroke.
    pub(crate) fn take(view: &UIView) -> Option<Self> {
        if view.downcast_ref::<objc2_ui_kit::UIScrollView>().is_some() {
            return None;
        }
        let layer = view.layer();
        let width = layer.borderWidth();
        let radius = layer.cornerRadius();
        if width <= 0.0 || radius <= 0.0 {
            return None;
        }
        let color = layer.borderColor();
        let bounds = view.bounds();
        let half = width / 2.0;
        let stroke = CAShapeLayer::new();
        stroke.setZPosition(IN_FRONT);
        stroke.setFillColor(None);
        stroke.setFrame(bounds);
        stroke.setLineWidth(width);
        stroke.setStrokeColor(color.as_deref());
        stroke.setPath(Some(&rounded(
            inset(bounds, half),
            layer_radii(&layer).inset(px(half as f32)),
        )));
        quiet(|| {
            layer.addSublayer(&stroke);
            layer.setBorderWidth(0.0);
            layer.setBorderColor(None);
        });
        Some(Self {
            view: objc2::rc::Weak::from_retained(&view.retain()),
            stroke,
            width,
            color,
        })
    }

    pub(crate) fn matches(&self, view: &UIView) -> bool {
        self.view
            .load()
            .is_some_and(|v| std::ptr::eq::<UIView>(&*v, view))
    }

    /// Removes the temporary stroke and restores the layer border unless a
    /// newer style update already wrote one while the menu was open.
    pub(crate) fn restore(self) {
        quiet(|| {
            self.stroke.removeFromSuperlayer();
            if let Some(view) = self.view.load() {
                let layer = view.layer();
                if layer.borderWidth() == 0.0 && layer.borderColor().is_none() {
                    layer.setBorderWidth(self.width);
                    layer.setBorderColor(self.color.as_deref());
                }
            }
        });
    }
}

/// The outline this module gave `view`, in its bounds: where its corners
/// differ, the path of its clip or fill layer; else the layer's own corners
/// (`set_corners`), only those its mask rounds.
pub(crate) fn outline(view: &UIView) -> Retained<UIBezierPath> {
    let layer = view.layer();
    // SAFETY: a snapshot of the sublayers, read on the main thread.
    let sublayers = unsafe { layer.sublayers() };
    let shaped = layer
        .mask()
        .into_iter()
        .chain(
            sublayers
                .iter()
                .flat_map(|s| s.to_vec())
                .filter(|l| l.zPosition() == BEHIND),
        )
        .find_map(|l| l.downcast::<CAShapeLayer>().ok()?.path());
    if let Some(path) = shaped {
        return UIBezierPath::bezierPathWithCGPath(&path);
    }
    UIBezierPath::bezierPathWithCGPath(&rounded(view.bounds(), layer_radii(&layer)))
}

/// A rectangle with the corners `radii` (circular or continuous).
pub(crate) fn rounded(rect: CGRect, radii: CornerRadii) -> CFRetained<CGMutablePath> {
    let path = CGMutablePath::new();
    add_rounded(&path, rect, radii, false);
    path
}

/// Adds a rectangle with the corners `radii` to `path`, counterclockwise
/// with `reverse` (a hole under the non-zero rule).
pub(crate) fn add_rounded(path: &CGMutablePath, rect: CGRect, radii: CornerRadii, reverse: bool) {
    let corners = radii.to_array().map(|r| (r.0 as CGFloat, r.0 as CGFloat));
    add_outline(path, rect, corners, radii.continuous, reverse);
}

/// Adds `nsh_core::shape::rounded_rect` to `path`.
fn add_outline(
    path: &CGMutablePath,
    rect: CGRect,
    corners: [(CGFloat, CGFloat); 4],
    continuous: bool,
    reverse: bool,
) {
    use nsh_core::{
        Corners, Point, Points,
        geometry::{bounds, point, size},
        shape::Segment,
    };
    let pt = |v: CGFloat| Points(v as f32);
    let rect = bounds(
        point(pt(rect.origin.x), pt(rect.origin.y)),
        size(pt(rect.size.width), pt(rect.size.height)),
    );
    let [tl, tr, br, bl] = corners.map(|(h, v)| size(pt(h), pt(v)));
    let corners = Corners {
        top_left: tl,
        top_right: tr,
        bottom_right: br,
        bottom_left: bl,
    };
    let cg = |p: Point<Points>| (p.x.0 as CGFloat, p.y.0 as CGFloat);
    let p = Some(path);
    let m = std::ptr::null();
    nsh_core::shape::rounded_rect(rect, corners, continuous, reverse, &mut |s| {
        // SAFETY: a valid mutable path and a null transform.
        unsafe {
            match s {
                Segment::Move(to) => {
                    let (x, y) = cg(to);
                    CGMutablePath::move_to_point(p, m, x, y)
                }
                Segment::Line(to) => {
                    let (x, y) = cg(to);
                    CGMutablePath::add_line_to_point(p, m, x, y)
                }
                Segment::Cubic([c1, c2, to]) => {
                    let ((a, b), (c, d), (x, y)) = (cg(c1), cg(c2), cg(to));
                    CGMutablePath::add_curve_to_point(p, m, a, b, c, d, x, y)
                }
                Segment::Close => CGMutablePath::close_subpath(p),
            }
        }
    });
}

/// Sets the corners of a layer that draws them itself: `r` on `corners`,
/// circular or continuous.
pub(crate) fn set_corners(layer: &CALayer, r: CGFloat, corners: CACornerMask, continuous: bool) {
    layer.setCornerRadius(r);
    layer.setMaskedCorners(corners);
    // SAFETY: immutable Core Animation constants.
    layer.setCornerCurve(unsafe {
        if continuous {
            kCACornerCurveContinuous
        } else {
            kCACornerCurveCircular
        }
    });
}

fn ui_color(color: Color) -> Option<Retained<UIColor>> {
    if color.is_transparent() {
        return None;
    }
    let (r, g, b, a) = color.to_f64();
    Some(UIColor::colorWithRed_green_blue_alpha(r, g, b, a))
}

pub(crate) fn cg_color(color: Color) -> Option<Retained<CGColor>> {
    // SAFETY: the CGColor is retained for as long as the caller keeps it.
    ui_color(color).map(|c| unsafe { c.CGColor() })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nsh_core::{BoxShadow, Effects, Style, StyleValue};
    use nsh_platform_apple::canvas_image::bitmap_context;
    use objc2_core_graphics::{CGBitmapContextGetData, CGPath};
    use objc2_quartz_core::CACurrentMediaTime;

    use super::*;
    use crate::test_tree::TestTree;

    #[test]
    fn delay_only_holds_opacity_until_the_model_value_is_revealed() {
        let layer = CALayer::new();
        let key = ns_string!("opacity");
        let mut style = Style::default();
        style
            .set("transition", StyleValue::Str("opacity 0ms linear 150ms"))
            .unwrap();
        let changes = crate::interaction::style_changes(
            &layer,
            &Decor::default(),
            &ViewStyle::default(),
            &style.view,
        );
        quiet(|| layer.setOpacity(0.25));
        for change in changes {
            change.start();
        }
        // SAFETY: read the animation installed on this layer.
        let hold = unsafe { layer.animationForKey(key) }
            .unwrap()
            .downcast::<CABasicAnimation>()
            .unwrap();
        assert_eq!(hold.duration(), 0.15);
        assert_eq!(hold.beginTime(), 0.0);
        for endpoint in [hold.fromValue(), hold.toValue()] {
            assert_eq!(
                endpoint
                    .unwrap()
                    .downcast::<NSNumber>()
                    .unwrap()
                    .floatValue(),
                1.0
            );
        }
        assert!(hold.isRemovedOnCompletion());
        assert_eq!(layer.opacity(), 0.25);
    }

    #[test]
    fn style_tracks_keep_their_targets_and_cancel_on_the_owning_layers() {
        use crate::interaction::style_changes;
        let layer = CALayer::new();
        let stroke = CAShapeLayer::new();
        let ring = CAShapeLayer::new();
        let decor = Decor {
            stroke: Some(stroke.clone()),
            ring: vec![ring.clone()],
            ..Default::default()
        };
        let mut style = Style::default();
        style
            .set(
                "transition",
                StyleValue::Str("colors 150ms linear 40ms, border-width 250ms, opacity 100ms"),
            )
            .unwrap();
        let style = style.view;
        quiet(|| {
            stroke.setStrokeColor(cg_color(Color::BLACK).as_deref());
            ring.setFillColor(cg_color(Color::BLACK).as_deref());
            stroke.setLineWidth(1.0);
        });
        let before = style_changes(&layer, &decor, &ViewStyle::default(), &style);
        quiet(|| {
            stroke.setStrokeColor(cg_color(Color(0xffff_ffff)).as_deref());
            ring.setFillColor(cg_color(Color(0xffff_ffff)).as_deref());
            stroke.setLineWidth(2.0);
        });
        let now = objc2_quartz_core::CACurrentMediaTime();
        for change in before {
            change.start();
        }
        // SAFETY: read only the animations installed on these layers.
        let animation = |layer: &CALayer, key| unsafe { layer.animationForKey(key) }.unwrap();
        let color = ns_string!("strokeColor");
        let width = ns_string!("lineWidth");
        let start = animation(&stroke, color).beginTime();
        assert!(start >= now + 0.039);
        assert_eq!(animation(&stroke, color).duration(), 0.15);
        assert_eq!(animation(&ring, ns_string!("fillColor")).duration(), 0.15);
        assert_eq!(animation(&stroke, width).duration(), 0.25);
        let before = style_changes(&layer, &decor, &style, &style);
        quiet(|| layer.setOpacity(0.5));
        for change in before {
            change.start();
        }
        assert_eq!(animation(&stroke, color).beginTime(), start);
        let mut reduced = style.clone();
        reduced.additional_transitions = None;
        let _ = style_changes(&layer, &decor, &style, &reduced);
        // SAFETY: a plain getter.
        assert!(unsafe { stroke.animationForKey(width) }.is_none());
        assert_eq!(animation(&stroke, color).beginTime(), start);
    }

    #[test]
    fn scroll_masks_stay_in_the_viewport() {
        // SAFETY: these views live on this test thread alone, in no window.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let viewport = CGRect::new(CGPoint::ZERO, CGSize::new(100.0, 100.0));
        let host = UIView::initWithFrame(UIView::alloc(mtm), viewport);
        let scroll = crate::native_view::scroll_view(mtm);
        host.addSubview(&scroll);
        scroll.setFrame(viewport);
        scroll.setContentSize(CGSize::new(500.0, 500.0));
        let content = UIView::new(mtm);
        content.setFrame(CGRect::new(CGPoint::ZERO, scroll.contentSize()));
        content.setBackgroundColor(Some(&UIColor::blackColor()));
        scroll.addSubview(&content);

        // Render through the parent so Core Animation applies the scroll
        // layer's bounds origin, just as it does on screen.
        let sample = || {
            let cx = bitmap_context(100, 100).unwrap();
            host.layer().renderInContext(&cx);
            // SAFETY: the live bitmap has 100 tightly packed rows of BGRA.
            let pixels = unsafe {
                std::slice::from_raw_parts(
                    CGBitmapContextGetData(Some(&cx)).cast::<u8>(),
                    100 * 100 * 4,
                )
            };
            let alpha = |x: usize, y: usize| pixels[4 * ((99 - y) * 100 + x) + 3];
            [alpha(50, 50), alpha(50, 5), alpha(50, 94), alpha(5, 50)]
        };
        let scroll_to = |x, y| {
            let offset = CGPoint::new(x, y);
            scroll.setContentOffset(offset);
            assert_eq!(scroll.bounds().origin, offset);
            // A bitmap shows the model layer, not an implicit animation
            // that would leave the mask trailing the scroll on screen.
            let mask = scroll.layer().mask().unwrap();
            // SAFETY: a plain getter.
            assert!(unsafe { mask.animationForKey(ns_string!("position")) }.is_none());
            sample()
        };
        let mut style = Style::default();
        let mut decor = Decor::default();
        let mut set = |key, value| {
            style.set(key, StyleValue::Str(value)).unwrap();
            decor.apply(&scroll, Kind::Scroll, &style.view, Color::TRANSPARENT, mtm);
        };
        set(
            "maskImage",
            "linear-gradient(transparent, black 20%, black 80%, transparent)",
        );
        let fade @ [center, top, bottom, left] = sample();
        assert_eq!((center, left), (255, 255));
        assert!((1..100).contains(&top) && (1..100).contains(&bottom));
        assert_eq!(scroll_to(0.0, 200.0), fade);
        assert_eq!(scroll_to(-2.0, -2.0), fade);
        assert_eq!(scroll_to(200.0, 0.0), fade);

        set("clipPath", "inset(0 0 0 10px)");
        let clipped = [255, top, bottom, 0];
        assert_eq!(sample(), clipped);
        assert_eq!(scroll_to(100.0, 200.0), clipped);
        set("clipPath", "none");
        assert_eq!(sample(), fade);
        set("clipPath", "inset(0 0 0 10px)");
        set("maskImage", "none");
        assert_eq!(sample(), [255, 255, 255, 0]);
        assert_eq!(scroll_to(200.0, 0.0), [255, 255, 255, 0]);
        set("clipPath", "none");
        assert_eq!(sample(), [255; 4]);
    }

    fn mask_styles() -> [ViewStyle; 2] {
        let mut style = Style::default();
        [
            ("maskImage", "linear-gradient(black, transparent)"),
            ("clipPath", "inset(5px)"),
        ]
        .map(|(key, value)| {
            style.set(key, StyleValue::Str(value)).unwrap();
            style.view.clone()
        })
    }

    #[test]
    fn scroll_masks_resize_without_animating_the_scroll_offset() {
        // SAFETY: these views live on this test thread alone, in no window.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let tree = TestTree::new();
        for style in mask_styles() {
            let scroll = crate::native_view::scroll_view(mtm);
            tree.hold(&scroll.layer());
            scroll.setBounds(CGRect::new(CGPoint::ZERO, CGSize::new(100.0, 100.0)));
            scroll.setContentSize(CGSize::new(100.0, 500.0));
            let mut decor = Decor::default();
            decor.apply(&scroll, Kind::Scroll, &style, Color::TRANSPARENT, mtm);

            scroll.setBounds(CGRect::new(CGPoint::ZERO, CGSize::new(100.0, 160.0)));
            let key = ns_string!("bounds.size");
            let resize = CABasicAnimation::animationWithKeyPath(Some(key));
            resize.setDuration(100.0);
            scroll.layer().addAnimation_forKey(&resize, Some(key));
            decor.apply_along(&scroll, Kind::Scroll, &style, Color::TRANSPARENT, mtm);
            scroll.setContentOffset(CGPoint::new(0.0, 200.0));

            // A non-additive position animation would pin the mask to
            // its pre-scroll position until the resize finished.
            let mask = scroll.layer().mask().unwrap();
            // SAFETY: a plain getter.
            let animates = |key| unsafe { mask.animationForKey(key) }.is_some();
            assert!(!animates(ns_string!("position")));
            assert!(animates(ns_string!("bounds")));
            if style.clip_path().is_some() {
                assert!(animates(ns_string!("path")));
                assert_eq!(mask.mask().unwrap().position(), CGPoint::ZERO);
            }
            assert_eq!(mask.position(), CGPoint::new(0.0, 200.0));
        }
    }

    #[test]
    fn a_keyboard_pan_does_not_change_a_views_mask_origin() {
        // SAFETY: the view lives on this test thread alone, in no window.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let view = UIView::new(mtm);
        view.setBounds(CGRect::new(
            CGPoint::new(0.0, 40.0),
            CGSize::new(100.0, 100.0),
        ));
        let mut decor = Decor::default();
        for style in mask_styles() {
            decor.apply(&view, Kind::View, &style, Color::TRANSPARENT, mtm);
            assert_eq!(view.layer().mask().unwrap().frame().origin, CGPoint::ZERO);
        }
    }

    #[test]
    fn scrolling_leaves_an_externally_attached_mask_alone() {
        // SAFETY: the view and mask live on this test thread alone, in no window.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let scroll = crate::native_view::scroll_view(mtm);
        scroll.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(100.0, 100.0)));
        scroll.setContentSize(CGSize::new(100.0, 400.0));
        let foreign = CALayer::new();
        foreign.setName(Some(ns_string!("nsh.scrollMask")));
        foreign.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(100.0, 100.0)));
        let before = foreign.position();
        assert_eq!(foreign.anchorPoint(), CGPoint::new(0.5, 0.5));
        // SAFETY: the scroll layer owns this foreign mask.
        unsafe { scroll.layer().setMask(Some(&foreign)) };
        // Restyling without an NSH mask must keep the host-attached mask intact.
        let mut decor = Decor::default();
        decor.apply(
            &scroll,
            Kind::Scroll,
            &Style::default().view,
            Color::TRANSPARENT,
            mtm,
        );
        assert!(
            scroll
                .layer()
                .mask()
                .is_some_and(|m| Retained::as_ptr(&m) == Retained::as_ptr(&foreign))
        );
        scroll.setContentOffset(CGPoint::new(0.0, 200.0));
        assert_eq!(foreign.position(), before);
        assert_eq!(foreign.frame().origin, CGPoint::ZERO);
    }

    #[test]
    fn clearing_scroll_mask_style_drops_ownership_even_behind_a_foreign_mask() {
        // SAFETY: the views and layers live on this test thread alone, in no window.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let scroll = crate::native_view::scroll_view(mtm);
        scroll.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(100.0, 100.0)));
        scroll.setContentSize(CGSize::new(100.0, 400.0));
        let mut decor = Decor::default();
        let masked = mask_styles().into_iter().next().unwrap();
        decor.apply(&scroll, Kind::Scroll, &masked, Color::TRANSPARENT, mtm);
        let former = scroll.layer().mask().unwrap();
        // Host swaps in its own mask while NSH still has maskImage, then NSH clears maskImage.
        let foreign = CALayer::new();
        // SAFETY: the scroll layer owns this foreign mask.
        unsafe { scroll.layer().setMask(Some(&foreign)) };
        decor.apply(
            &scroll,
            Kind::Scroll,
            &Style::default().view,
            Color::TRANSPARENT,
            mtm,
        );
        // Host restores the former mask later: NSH must no longer treat it as owned.
        // SAFETY: the scroll layer owns this restored mask.
        unsafe { scroll.layer().setMask(Some(&former)) };
        let before = former.position();
        scroll.setContentOffset(CGPoint::new(0.0, 120.0));
        assert_eq!(former.position(), before);
    }

    #[test]
    fn animated_bounds_origin_is_mirrored_onto_the_scroll_mask() {
        // SAFETY: the view and layers live on this test thread alone, in no window.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let scroll = crate::native_view::scroll_view(mtm);
        let tree = TestTree::new();
        tree.hold(&scroll.layer());
        scroll.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(100.0, 200.0)));
        scroll.setContentSize(CGSize::new(100.0, 600.0));
        let mut decor = Decor::default();
        let [masked, both] = mask_styles();
        decor.apply(&scroll, Kind::Scroll, &masked, Color::TRANSPARENT, mtm);
        let mask = scroll.layer().mask().unwrap();

        // Simulate UIKit's additive `bounds.origin` animation (as installed by
        // keyboard avoidance inside `UIView::animateWithDuration`).
        let key = ns_string!("bounds.origin");
        let anim = CABasicAnimation::animationWithKeyPath(Some(key));
        anim.setDuration(100.0);
        anim.setAdditive(true);
        scroll.layer().addAnimation_forKey(&anim, Some(key));
        scroll.setContentOffset(CGPoint::new(0.0, 80.0));
        let mirrored = |layer: &CALayer| {
            // SAFETY: plain Core Animation getter.
            unsafe { layer.animationForKey(ns_string!("position")) }
                .and_then(|a| a.downcast::<CABasicAnimation>().ok())
        };
        let pos = mirrored(&mask).expect("mask mirrors the running bounds.origin animation");
        assert!(pos.isAdditive());
        assert_eq!(pos.duration(), 100.0);
        assert_eq!(mask.position(), CGPoint::new(0.0, 80.0));

        // Retiming `bounds.origin` (as `KeyboardMotion::aligned` does) updates the mirror.
        let retimed = CABasicAnimation::animationWithKeyPath(Some(key));
        retimed.setDuration(100.0);
        retimed.setAdditive(true);
        let begin = CACurrentMediaTime() + 50.0;
        retimed.setBeginTime(begin);
        scroll.layer().addAnimation_forKey(&retimed, Some(key));
        crate::native_view::sync_scroll_mask(&scroll);
        assert_eq!(mirrored(&mask).unwrap().beginTime(), begin);

        // Swapping the outer mask mid-animation (adding `clipPath`) carries the mirror
        // over to the new outer clip and clears the old mirror from the now-nested gradient.
        decor.apply(&scroll, Kind::Scroll, &both, Color::TRANSPARENT, mtm);
        let swapped = scroll.layer().mask().unwrap();
        assert_ne!(Retained::as_ptr(&swapped), Retained::as_ptr(&mask));
        let swapped_pos = mirrored(&swapped).expect("swapped outer mask inherits mirror");
        assert!(swapped_pos.isAdditive());
        assert_eq!(swapped_pos.beginTime(), begin);
        assert_eq!(swapped.position(), CGPoint::new(0.0, 80.0));
        assert!(mirrored(&swapped.mask().unwrap()).is_none());

        // A concurrent animated resize (`apply_along`) must keep the mirrored additive
        // position animation intact instead of replacing it with a non-additive one.
        scroll.setBounds(CGRect::new(
            CGPoint::new(0.0, 80.0),
            CGSize::new(100.0, 240.0),
        ));
        let resize_key = ns_string!("bounds.size");
        let resize = CABasicAnimation::animationWithKeyPath(Some(resize_key));
        resize.setDuration(100.0);
        scroll
            .layer()
            .addAnimation_forKey(&resize, Some(resize_key));
        decor.apply_along(&scroll, Kind::Scroll, &both, Color::TRANSPARENT, mtm);
        let after_resize = mirrored(&swapped).expect("mirror survives resize");
        assert!(after_resize.isAdditive());
        assert_eq!(after_resize.beginTime(), begin);

        // Cancelling all animations on the scroll layer (as removal cancellation does)
        // clears the mirrored animation when synchronized.
        scroll.layer().removeAllAnimations();
        crate::native_view::sync_scroll_mask(&scroll);
        assert!(mirrored(&swapped).is_none());
        assert_eq!(swapped.position(), CGPoint::new(0.0, 80.0));

        // Once the origin animation is gone, an immediate scroll keeps no mirrored animation.
        scroll.setContentOffset(CGPoint::new(0.0, 140.0));
        assert!(mirrored(&swapped).is_none());
        assert_eq!(swapped.position(), CGPoint::new(0.0, 140.0));
    }

    fn size_of(value: &AnyObject, key: &NSString) -> CGSize {
        if key.to_string() == "bounds" {
            // SAFETY: `bounds` is an NSValue of a CGRect.
            let rect: CGRect = unsafe { msg_send![value, CGRectValue] };
            rect.size
        } else {
            // SAFETY: the other keys checked here are CGPaths.
            let path: &CGPath = unsafe { &*(value as *const AnyObject).cast::<CGPath>() };
            CGPath::bounding_box(Some(path)).size
        }
    }

    /// The newest animation of a frame, whatever the order and the begin
    /// times: one that joins the keyboard's motion begins before the one it
    /// interrupts.
    #[test]
    fn the_newest_frame_animation_is_the_one_added_last() {
        let layer = CALayer::new();
        let tree = TestTree::new();
        tree.hold(&layer);
        let add = |key: &NSString, damping: f64, date: &dyn Fn(&CASpringAnimation)| {
            let a = CASpringAnimation::animationWithKeyPath(Some(ns_string!("bounds.size")));
            a.setDamping(damping);
            a.setDuration(100.0);
            date(&a);
            layer.addAnimation_forKey(&a, Some(key));
        };
        let newest = || {
            let a = frame_animation(&layer).expect("an animation");
            a.downcast::<CASpringAnimation>()
                .expect("a spring")
                .damping()
        };
        let now = CACurrentMediaTime();
        CATransaction::begin();
        add(ns_string!("bounds.size-2"), 2.0, &|a| {
            a.setBeginTime(now - 0.1)
        });
        add(ns_string!("bounds.size"), 1.0, &|a| {
            a.setBeginTime(now - 0.4)
        });
        assert_eq!(newest(), 2.0);
        add(ns_string!("bounds.size-3"), 3.0, &|a| {
            dated_back(a, now - 0.6, now)
        });
        add(ns_string!("position"), 1.0, &|a| a.setBeginTime(now - 0.4));
        assert_eq!(newest(), 3.0);
        add(ns_string!("bounds.size-4"), 4.0, &|_| {});
        assert_eq!(newest(), 4.0);
        CATransaction::commit();
    }

    /// Once a layout animation resized a view (UIKit's spring on its own
    /// layer's frame), what is drawn at its size moves with it: the box
    /// shadow and its mask start from the old size on that spring. They
    /// took the new size at once, so a `0 1px 0` shadow drew a line where
    /// the view would end while it was still growing into it (a shared
    /// element opening, a row of tiles turning into a column).
    #[test]
    fn a_box_shadow_moves_with_a_resize_uikit_animates() {
        // SAFETY: the view and its layers live on this test thread alone,
        // in no window.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let view = UIView::new(mtm);
        let tree = TestTree::new();
        tree.hold(&view.layer());
        let (old, new) = (CGSize::new(80.0, 64.0), CGSize::new(368.0, 160.0));
        view.setBounds(CGRect::new(CGPoint::ZERO, old));
        let style = ViewStyle {
            effects: Some(Arc::new(Effects {
                box_shadows: vec![BoxShadow {
                    offset_y: px(1.0),
                    color: Color::rgba(0, 0, 0, 20),
                    ..BoxShadow::default()
                }],
                ..Effects::default()
            })),
            ..ViewStyle::default()
        };
        let mut decor = Decor::default();
        decor.apply(&view, Kind::View, &style, Color::TRANSPARENT, mtm);

        // What a layout animation leaves: the new size, and UIKit's spring
        // (an additive one, as UIKit's are) on the layer's frame.
        view.setBounds(CGRect::new(CGPoint::ZERO, new));
        let spring = CASpringAnimation::animationWithKeyPath(Some(ns_string!("bounds.size")));
        spring.setStiffness(380.0);
        spring.setDamping(39.0);
        spring.setDuration(100.0);
        spring.setAdditive(true);
        view.layer()
            .addAnimation_forKey(&spring, Some(ns_string!("bounds.size")));
        decor.apply_along(&view, Kind::View, &style, Color::TRANSPARENT, mtm);

        // SAFETY: a plain getter.
        let shadow = unsafe { view.layer().sublayers() }
            .into_iter()
            .flat_map(|s| s.to_vec())
            .find(|l| l.shadowOpacity() > 0.0)
            .expect("a shadow layer");
        assert_eq!(shadow.bounds().size, new);
        let mask = shadow.mask().expect("the shadow's mask");
        for (layer, key) in [
            (&*shadow, ns_string!("shadowPath")),
            (&*shadow, ns_string!("bounds")),
            (&*mask, ns_string!("path")),
        ] {
            // SAFETY: a plain getter.
            let a = unsafe { layer.animationForKey(key) }
                .and_then(|a| a.downcast::<CASpringAnimation>().ok())
                .unwrap_or_else(|| panic!("{key} moves with the view on its spring"));
            assert_eq!(
                (a.stiffness(), a.damping(), a.duration()),
                (spring.stiffness(), spring.damping(), spring.duration()),
                "{key}: the view's spring"
            );
            assert!(!a.isAdditive(), "{key}: from one value to the other");
            let (from, to) = (a.fromValue(), a.toValue());
            let (from, to) = (from.expect("from"), to.expect("to"));
            // The mask's path is the area around the box, out to the
            // shadow's reach (its offset and 4 points on each side).
            let reach = |s: CGSize| CGSize::new(s.width + 10.0, s.height + 10.0);
            let (old, new) = if key.to_string() == "path" {
                (reach(old), reach(new))
            } else {
                (old, new)
            };
            assert_eq!(size_of(&from, key), old, "{key} starts at the old size");
            assert_eq!(size_of(&to, key), new, "{key} ends at the new size");
            assert_eq!(a.initialVelocity(), 0.0, "{key} starts from rest");
            // As if it had been under way for a while, on a spring so soft
            // that a busy machine still finds it moving.
            // SAFETY: CAAnimation conforms to NSCopying; the copy is ours.
            let a: Retained<CASpringAnimation> = unsafe { msg_send![&*a, copy] };
            a.setStiffness(0.05);
            a.setDamping(0.44);
            a.setDuration(100.0);
            a.setBeginTime(CACurrentMediaTime() - 4.0);
            layer.addAnimation_forKey(&a, Some(key));
        }

        // Sent back midway, the view goes on at its speed (UIKit's springs
        // add up), and what is drawn at its size with it.
        view.setBounds(CGRect::new(CGPoint::ZERO, old));
        view.layer()
            .addAnimation_forKey(&spring, Some(ns_string!("bounds.size-2")));
        // The interrupted one runs on, listed after the new one as UIKit's.
        // SAFETY: CAAnimation conforms to NSCopying; the copy is ours.
        let under_way: Retained<CASpringAnimation> = unsafe { msg_send![&*spring, copy] };
        under_way.setBeginTime(CACurrentMediaTime() - 0.4);
        under_way.setDuration(100.0);
        view.layer()
            .removeAnimationForKey(ns_string!("bounds.size"));
        view.layer()
            .addAnimation_forKey(&under_way, Some(ns_string!("bounds.size")));
        decor.apply_along(&view, Kind::View, &style, Color::TRANSPARENT, mtm);
        for (layer, key) in [
            (&*shadow, ns_string!("shadowPath")),
            (&*shadow, ns_string!("bounds")),
            (&*mask, ns_string!("path")),
        ] {
            // SAFETY: a plain getter.
            let a = unsafe { layer.animationForKey(key) }
                .and_then(|a| a.downcast::<CASpringAnimation>().ok())
                .unwrap_or_else(|| panic!("{key} moves back on the view's spring"));
            let v = a.initialVelocity();
            assert!(
                (-10.0..-0.005).contains(&v),
                "{key} goes on where it went: {v}"
            );
        }
    }

    fn make_border_scroll(
        mtm: MainThreadMarker,
    ) -> (Retained<UIView>, Retained<objc2_ui_kit::UIScrollView>) {
        let host = UIView::initWithFrame(
            UIView::alloc(mtm),
            CGRect::new(CGPoint::ZERO, CGSize::new(260.0, 260.0)),
        );
        host.addSubview(&crate::native_view::scroll_view(mtm));
        let scroll = crate::mount::first_scroll_view(&host).unwrap();
        scroll.setFrame(CGRect::new(
            CGPoint::new(20.0, 20.0),
            CGSize::new(220.0, 220.0),
        ));
        scroll.setContentSize(CGSize::new(900.0, 2000.0));
        (host, scroll)
    }

    fn apply_border_kv(
        decor: &mut Decor,
        scroll: &UIView,
        kv: &[(&str, StyleValue)],
        mtm: MainThreadMarker,
    ) {
        let mut style = Style::default();
        for &(k, ref v) in kv {
            style.set(k, v.clone()).unwrap();
        }
        decor.apply(scroll, Kind::Scroll, &style.view, Color::TRANSPARENT, mtm);
    }

    /// Renders `host` offscreen into fresh BGRA bytes (rows still bottom-up in
    /// the raw buffer; `red_at` maps top-down coordinates).
    fn render_bgra(host: &UIView) -> Vec<u8> {
        let cx = bitmap_context(260, 260).unwrap();
        host.layer().renderInContext(&cx);
        // SAFETY: live 260x260 bitmap of 4-byte BGRA pixels.
        unsafe {
            std::slice::from_raw_parts(
                CGBitmapContextGetData(Some(&cx)).cast::<u8>(),
                260 * 260 * 4,
            )
            .to_vec()
        }
    }

    fn red_at(px: &[u8], x: usize, y: usize) -> bool {
        let i = 4 * ((259 - y) * 260 + x);
        px[i + 2] > 150 && px[i + 1] < 90 && px[i] < 100
    }

    fn red_frac(px: &[u8], horiz: bool, fixed: usize, a: usize, b: usize) -> f64 {
        (a..b)
            .filter(|&t| {
                if horiz {
                    red_at(px, t, fixed)
                } else {
                    red_at(px, fixed, t)
                }
            })
            .count() as f64
            / (b - a) as f64
    }

    fn red_bits(px: &[u8], horiz: bool, fixed: usize, a: usize, b: usize) -> Vec<bool> {
        (a..b)
            .map(|t| {
                if horiz {
                    red_at(px, t, fixed)
                } else {
                    red_at(px, fixed, t)
                }
            })
            .collect()
    }

    #[test]
    fn scroll_ring_stroke_and_layer_borders_stay_fixed_in_viewport_pixels() {
        // SAFETY: these views live on this test thread alone, in no window.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };

        let run_case = |label: &str, kv: &[(&str, StyleValue)], widths: [usize; 4], solid: bool| {
            let (host, scroll) = make_border_scroll(mtm);
            let content = UIView::new(mtm);
            content.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(900.0, 2000.0)));
            content.setBackgroundColor(Some(&UIColor::whiteColor()));
            scroll.addSubview(&content);
            let mut decor = Decor::default();
            apply_border_kv(&mut decor, &scroll, kv, mtm);

            let [tw, rw, bw, lw] = widths;
            let top_y = 20 + tw / 2;
            let right_x = 20 + 220 - (rw + 1) / 2;
            let bottom_y = 20 + 220 - (bw + 1) / 2;
            let left_x = 20 + lw / 2;

            let sample = || {
                let px = render_bgra(&host);
                (
                    [
                        red_frac(&px, true, top_y, 60, 180),
                        red_frac(&px, false, right_x, 60, 200),
                        red_frac(&px, true, bottom_y, 60, 180),
                        red_frac(&px, false, left_x, 60, 200),
                    ],
                    red_bits(&px, true, bottom_y, 60, 180),
                    red_bits(&px, false, left_x, 60, 200),
                )
            };

            let (base_f, base_b, base_l) = sample();
            for (i, f) in base_f.iter().enumerate() {
                if solid {
                    assert!(
                        *f > 0.9,
                        "{label}: initial solid border line {i} red fraction {f} (expected >0.9)"
                    );
                } else {
                    assert!(
                        *f > 0.25 && *f < 0.8,
                        "{label}: initial dashed line {i} fraction {f}"
                    );
                }
            }

            for (ox, oy) in [(0.0, 430.0), (25.0, 710.0)] {
                let offset = CGPoint::new(ox, oy);
                scroll.setContentOffset(offset);
                assert_eq!(scroll.bounds().origin, offset);
                let (f, bot, left) = sample();
                for (i, v) in f.iter().enumerate() {
                    let ok = if solid {
                        *v > 0.9 && *v <= 1.0
                    } else {
                        *v > 0.25 && *v < 0.8
                    };
                    assert!(
                        ok,
                        "{label} after scroll ({ox},{oy}): border line {i} red fraction {v} moved with content"
                    );
                }
                assert_eq!(
                    bot, base_b,
                    "{label} after scroll ({ox},{oy}): bottom border pixel pattern shifted"
                );
                assert_eq!(
                    left, base_l,
                    "{label} after scroll ({ox},{oy}): left border pixel pattern shifted"
                );
            }
        };

        run_case(
            "ring unequal widths",
            &[
                ("borderTopWidth", StyleValue::Number(14.0)),
                ("borderRightWidth", StyleValue::Number(18.0)),
                ("borderBottomWidth", StyleValue::Number(10.0)),
                ("borderLeftWidth", StyleValue::Number(8.0)),
                ("borderColor", StyleValue::Str("#e01020".into())),
            ],
            [14, 18, 10, 8],
            true,
        );
        run_case(
            "uniform dashed stroke",
            &[
                ("borderWidth", StyleValue::Number(8.0)),
                ("borderColor", StyleValue::Str("#e01020".into())),
                ("borderStyle", StyleValue::Str("dashed".into())),
            ],
            [8, 8, 8, 8],
            false,
        );
        run_case(
            "uniform solid layer border control",
            &[
                ("borderWidth", StyleValue::Number(8.0)),
                ("borderColor", StyleValue::Str("#e01020".into())),
            ],
            [8, 8, 8, 8],
            true,
        );
    }

    #[test]
    fn scroll_border_overlay_releases_when_border_removed_or_becomes_layer_border() {
        // SAFETY: these views live on this test thread alone, in no window.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let (host, scroll) = make_border_scroll(mtm);
        let mut decor = Decor::default();

        let sample = || {
            let px = render_bgra(&host);
            (
                red_frac(&px, true, 235, 60, 180),
                red_frac(&px, true, 236, 60, 180),
                red_frac(&px, false, 24, 60, 200),
            )
        };

        // 1. Non-uniform ring: stays at viewport bottom after scroll.
        apply_border_kv(
            &mut decor,
            &scroll,
            &[
                ("borderTopWidth", StyleValue::Number(14.0)),
                ("borderRightWidth", StyleValue::Number(18.0)),
                ("borderBottomWidth", StyleValue::Number(10.0)),
                ("borderLeftWidth", StyleValue::Number(8.0)),
                ("borderColor", StyleValue::Str("#e01020".into())),
            ],
            mtm,
        );
        scroll.setContentOffset(CGPoint::new(0.0, 350.0));
        assert!(sample().0 > 0.9);

        // 2. Remove border: no red left anywhere on border lines (no stray leftover layers).
        apply_border_kv(&mut decor, &scroll, &[], mtm);
        assert_eq!(scroll.layer().borderWidth(), 0.0);
        scroll.setContentOffset(CGPoint::new(0.0, 120.0));
        let after_remove = sample();
        assert!(
            after_remove.0 < 0.05 && after_remove.1 < 0.05 && after_remove.2 < 0.05,
            "leftover red after removal: {after_remove:?}"
        );

        // 3. Uniform solid -> layer's own border, fixed after scroll.
        apply_border_kv(
            &mut decor,
            &scroll,
            &[
                ("borderWidth", StyleValue::Number(8.0)),
                ("borderColor", StyleValue::Str("#e01020".into())),
            ],
            mtm,
        );
        scroll.setContentOffset(CGPoint::new(0.0, 610.0));
        assert!(sample().0 > 0.95);

        // 4. Switch same uniform border to dashed: fixed at bottom (y = 236) after scroll.
        apply_border_kv(
            &mut decor,
            &scroll,
            &[
                ("borderWidth", StyleValue::Number(8.0)),
                ("borderColor", StyleValue::Str("#e01020".into())),
                ("borderStyle", StyleValue::Str("dashed".into())),
            ],
            mtm,
        );
        scroll.setContentOffset(CGPoint::new(0.0, 900.0));
        let dash_at_900 = sample().1;
        assert!(
            dash_at_900 > 0.2 && dash_at_900 < 0.85,
            "dashed bottom fraction {dash_at_900}"
        );
        scroll.setContentOffset(CGPoint::new(0.0, 1300.0));
        assert!((sample().1 - dash_at_900).abs() < 0.03);

        // 5. Back to uniform solid: dashed stroke layer removed, solid layer border remains.
        apply_border_kv(
            &mut decor,
            &scroll,
            &[
                ("borderWidth", StyleValue::Number(8.0)),
                ("borderColor", StyleValue::Str("#e01020".into())),
            ],
            mtm,
        );
        scroll.setContentOffset(CGPoint::new(0.0, 1500.0));
        assert!(sample().0 > 0.95);
    }

    fn px_bgr(px: &[u8], x: usize, y: usize) -> (u8, u8, u8) {
        let i = 4 * ((259 - y) * 260 + x);
        (px[i], px[i + 1], px[i + 2])
    }

    #[test]
    fn scroll_gradient_and_inset_stay_fixed_below_content() {
        // SAFETY: these views live on this test thread alone, in no window.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let (host, scroll) = make_border_scroll(mtm);
        let mut decor = Decor::default();
        apply_border_kv(
            &mut decor,
            &scroll,
            &[
                ("backgroundColor", StyleValue::Str("#ffffff".into())),
                (
                    "backgroundImage",
                    StyleValue::Str("linear-gradient(#e01020, #1448e0)".into()),
                ),
            ],
            mtm,
        );
        let g0 = px_bgr(&render_bgra(&host), 100, 30);
        scroll.setContentOffset(CGPoint::new(0.0, 110.0));
        let g1 = px_bgr(&render_bgra(&host), 100, 30);
        assert_eq!(g0, g1, "gradient pixel at viewport top moved with content");

        apply_border_kv(
            &mut decor,
            &scroll,
            &[(
                "boxShadow",
                StyleValue::Str("inset 0 0 0 12px #00aa00".into()),
            )],
            mtm,
        );
        scroll.setContentOffset(CGPoint::new(0.0, 0.0));
        let in_ring0 = px_bgr(&render_bgra(&host), 25, 100);
        scroll.setContentOffset(CGPoint::new(0.0, 110.0));
        let in_ring1 = px_bgr(&render_bgra(&host), 25, 100);
        assert_eq!(
            in_ring0, in_ring1,
            "inset shadow ring pixel moved with content"
        );

        // Inset shadows stay below content, as at offset 0.
        let child = UIView::initWithFrame(
            UIView::alloc(mtm),
            CGRect::new(CGPoint::ZERO, CGSize::new(220.0, 600.0)),
        );
        child.setBackgroundColor(Some(&UIColor::redColor()));
        scroll.addSubview(&child);
        let covered = px_bgr(&render_bgra(&host), 25, 100);
        assert!(
            covered.2 > 180 && covered.1 < 90,
            "inset shadow lifted over content: {covered:?}"
        );
    }

    #[test]
    fn scroll_veil_and_outline_stay_at_viewport() {
        // SAFETY: these views live on this test thread alone, in no window.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let (host, scroll) = make_border_scroll(mtm);
        let mut decor = Decor::default();
        apply_border_kv(
            &mut decor,
            &scroll,
            &[
                ("backgroundColor", StyleValue::Str("#ffffff".into())),
                ("filter", StyleValue::Str("brightness(0.5)".into())),
            ],
            mtm,
        );
        let v0 = px_bgr(&render_bgra(&host), 100, 100);
        scroll.setContentOffset(CGPoint::new(0.0, 110.0));
        let v1 = px_bgr(&render_bgra(&host), 100, 100);
        assert_eq!(v0, v1, "brightness veil pixel moved with content");

        apply_border_kv(
            &mut decor,
            &scroll,
            &[
                ("filter", StyleValue::Str("brightness(1)".into())),
                ("outlineWidth", StyleValue::Number(5.0)),
                ("outlineColor", StyleValue::Str("#9333ea".into())),
                ("outlineOffset", StyleValue::Number(3.0)),
            ],
            mtm,
        );
        scroll.setContentOffset(CGPoint::new(0.0, 0.0));
        let before = render_bgra(&host);
        scroll.setContentOffset(CGPoint::new(0.0, 110.0));
        let after = render_bgra(&host);
        assert_eq!(
            before, after,
            "outline drew pixels into the scrolled viewport"
        );
    }

    #[test]
    fn scroll_backdrop_layer_stays_at_viewport() {
        // SAFETY: these views live on this test thread alone, in no window.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let (_host, scroll) = make_border_scroll(mtm);
        let mut decor = Decor::default();
        apply_border_kv(
            &mut decor,
            &scroll,
            &[("backdropFilter", StyleValue::Str("blur(12px)".into()))],
            mtm,
        );
        scroll.setContentOffset(CGPoint::new(0.0, 110.0));
        let origin = decor.visual.backdrop_view().unwrap().frame().origin;
        assert_eq!(
            origin.y,
            scroll.bounds().origin.y,
            "backdrop view left viewport origin"
        );
    }
}
