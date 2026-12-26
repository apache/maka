//! The host elements beyond views, texts and images: inputs, scroll views,
//! navigation stacks and their screens, modals, canvases, web views, videos
//! and the embedder's native components, with their props and typed events. Their props are the
//! core's [`Prop`]s, kept per element and diffed by kind: a prop an
//! element's binding (or a region's element made again) no longer sets
//! goes back to its default, as when JS clears it.

use std::sync::Arc;

use super::{
    Accessible, AnyElement, Interactive, IntoReactive, Reactive,
    builder::{BoundAttrs, ElNode, Element, IntoElement, IntoListener, Listener, ParentElement},
    events::{
        self, CaretEvent, Composition, HintReason, NativeEvent, OverlayPosition, Selection,
        ShaderErrorEvent, VideoInfo, VideoProgress, WebNavigation,
    },
};
use crate::{
    AudioSession, AutoCapitalize, AutoFill, Color, EventKind, HeaderSlot, HeaderTitleAlign, Hsla,
    JsonValue, KeyboardAppearance, KeyboardType, ModalAnimation, ModalPresentation, ModalProp,
    NativeProp, OverlayProp, PasteBehavior, PasteEvent, Points, Prop, ResizeMode, ReturnKeyType,
    Rgba, ScreenAnimation, ScreenProp, ScrollProp, SheetDetent, Size, StatusBarSetting,
    SubmitBehavior, Tag, WebSource,
    canvas::{
        CanvasFont, CanvasGradient, CanvasImage, CanvasOp, CanvasTextAlign, CanvasTextBaseline,
        Composite, Drawing, FillRule, LineCap, LineJoin, Num, Paint, Path, PathOp, ViewPaint,
    },
    geometry::{Bounds, Corners, Percentage, Point, Radians, ScaledPixels},
    js::host::HostProps,
    overlay::{Align, OverlayAnchor, Placement},
    style::SvgPaint,
};

/// Whether `a` and `b` set the same property (their values aside).
pub(crate) fn same_kind(a: &Prop, b: &Prop) -> bool {
    match (a, b) {
        (Prop::ComponentProp(a, _), Prop::ComponentProp(b, _)) => a == b,
        (Prop::ComponentPropBinding(a, _), Prop::ComponentPropBinding(b, _)) => a == b,
        (Prop::RustProp(a, _), Prop::RustProp(b, _)) => a == b,
        _ => HostProps::same_kind(a, b),
    }
}

/// `prop`'s property at its default (what clearing it from JS sets), for
/// the props elements set; `None` for those set once.
pub(crate) fn reset(prop: &Prop) -> Option<Prop> {
    match prop {
        Prop::ComponentProp(name, _) => Some(Prop::ComponentProp(name.clone(), None)),
        Prop::ComponentPropBinding(name, _) => Some(Prop::ComponentPropBinding(name.clone(), None)),
        Prop::RustProp(name, _) => Some(Prop::RustProp(name, None)),
        _ => HostProps::reset(prop),
    }
}

/// Sets `prop` on `node`, replacing the value of the same property.
pub(crate) fn set(node: &mut ElNode, prop: Prop) {
    set_in(&mut node.attrs.props, prop);
}

crate::static_reactive!(Color: Color);
crate::static_reactive!(crate::drag::DragValue: crate::drag::DragValue);
crate::static_reactive!(Hsla: Hsla, Rgba, Color);
crate::static_reactive!(crate::AccessibilityRole: crate::AccessibilityRole);
crate::static_reactive!(AutoCapitalize: AutoCapitalize);
crate::static_reactive!(AutoFill: AutoFill);
crate::static_reactive!(crate::HeaderSystemItem: crate::HeaderSystemItem);
crate::static_reactive!(crate::HeaderItem: crate::HeaderItem);
crate::static_reactive!(Vec<crate::HeaderItem>: Vec<crate::HeaderItem>);
crate::static_reactive!(super::header::HeaderItem: super::header::HeaderItem);
crate::static_reactive!(Vec<super::header::HeaderItem>: Vec<super::header::HeaderItem>);
crate::static_reactive!(Vec<super::desktop::MenuItem>: Vec<super::desktop::MenuItem>);
crate::static_reactive!(Option<Vec<super::desktop::MenuItem>>: Vec<super::desktop::MenuItem>);
crate::static_reactive!(SheetDetent: SheetDetent);
crate::static_reactive!(Vec<SheetDetent>: Vec<SheetDetent>);
crate::static_reactive!(KeyboardAppearance: KeyboardAppearance);
crate::static_reactive!(KeyboardType: KeyboardType);
crate::static_reactive!(ModalAnimation: ModalAnimation);
crate::static_reactive!(ModalPresentation: ModalPresentation);
crate::static_reactive!(ResizeMode: ResizeMode);
crate::static_reactive!(ReturnKeyType: ReturnKeyType);
crate::static_reactive!(SubmitBehavior: SubmitBehavior);
crate::static_reactive!(PasteBehavior: PasteBehavior);
crate::static_reactive!(crate::EllipsizeMode: crate::EllipsizeMode);
crate::static_reactive!(JsonValue: JsonValue);
crate::static_reactive!(StatusBarSetting: StatusBarSetting, crate::StatusBarStyle);
crate::static_reactive!(Placement: Placement);
crate::static_reactive!(Align: Align);
crate::static_reactive!(OverlayAnchor: OverlayAnchor);
crate::static_reactive!(crate::SharedResize: crate::SharedResize);

/// Sets `prop` among `props`, replacing one of its kind.
pub(crate) fn set_in(props: &mut Vec<Prop>, prop: Prop) {
    match props.iter_mut().find(|p| same_kind(p, &prop)) {
        Some(p) => *p = prop,
        None => props.push(prop),
    }
}

/// Sets the prop `prop` makes of `value`: now when it is static, else as a
/// bound part.
pub(crate) fn bind_prop<T: 'static>(
    node: &mut ElNode,
    value: impl IntoReactive<T>,
    prop: impl Fn(T) -> Prop + 'static,
) {
    node.bind_attr(value, move |attrs, v| set_in(&mut attrs.props, prop(v)));
}

/// Adds a typed listener of `kind`.
fn listen<T: ?Sized + ToOwned + 'static>(
    node: &mut ElNode,
    kind: EventKind,
    listener: Listener<T>,
    decode: events::Decode<T>,
) {
    node.handlers.push((kind, events::typed(listener, decode)));
}

macro_rules! host_element {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone)]
        pub struct $name(ElNode);

        impl Element for $name {
            fn node(&mut self) -> &mut ElNode {
                &mut self.0
            }
        }

        impl IntoElement for $name {
            fn into_element(self) -> AnyElement {
                AnyElement(self.0)
            }
        }

        impl Accessible for $name {}
        impl Interactive for $name {}

        impl super::builder::IntoTooltip for $name {
            fn apply_tooltip(self, node: &mut ElNode) {
                self.into_element().apply_tooltip(node);
            }
        }

        // Not every element has props of its own and events.
        #[allow(dead_code)]
        impl $name {
            fn set(mut self, prop: Prop) -> Self {
                set(&mut self.0, prop);
                self
            }

            fn bind_prop<T: 'static>(
                mut self,
                value: impl IntoReactive<T>,
                prop: impl Fn(T) -> Prop + 'static,
            ) -> Self {
                bind_prop(&mut self.0, value, prop);
                self
            }

            fn listen<T: ?Sized + ToOwned + 'static>(
                mut self,
                kind: EventKind,
                listener: Listener<T>,
                decode: events::Decode<T>,
            ) -> Self {
                listen(&mut self.0, kind, listener, decode);
                self
            }
        }
    };
}

host_element! {
    /// A text field (`<input>`), made by [`input`]: one line, or several
    /// with [`Input::multiline`]. Its text style comes from its styles.
    Input
}

host_element! {
    /// A scroll view (`<scroll>`), made by [`scroll`]: its children are its
    /// content.
    Scroll
}

host_element! {
    /// A native navigation stack (`<stack>`, TS: `NavStack` of `nsh/base`),
    /// made by `nsh_base::nav_stack`:
    /// UINavigationController on iOS (swipe back, native header), a stack
    /// with a toolbar and predictive back on Android. Its children are its
    /// [`NavPage`]s, bottom to top.
    NavStack
}

host_element! {
    /// One page of a [`NavStack`] (`<screen>`, TS: `NavPage` of `nsh/base`),
    /// made by `nsh_base::nav_page`: its header options and its content (its
    /// children).
    NavPage
}

host_element! {
    /// A dialog (`<modal>`, TS: `Dialog` of `nsh/base`), made by
    /// `nsh_base::dialog`: presented while it is in the view, over everything
    /// else; its children are its content.
    Dialog
}

host_element! {
    /// A bar over the keyboard (`<inputaccessory>`, TS: `InputAccessoryView`
    /// of `nsh/ios`), made by [`input_accessory_view`]: its children are its
    /// content.
    InputAccessoryView
}

host_element! {
    /// A view drawn with a [`Drawing`] (`<canvas>`), made by [`canvas`].
    CanvasView
}

host_element! {
    /// An SVG drawn as authored, made by [`svg`].
    Svg
}

host_element! {
    /// A view whose box a shader draws under its children (`<shader>`, TS:
    /// `Shader` of `nsh`), made by [`shader`] ([`crate::shader`]).
    ShaderView
}

host_element! {
    /// A web page (`<webview>`), made by [`web_view`].
    WebView
}

host_element! {
    /// A video player (`<video>`), made by [`video`].
    Video
}

host_element! {
    /// A native component the embedding app registered (`<native>`), made
    /// by [`native`].
    NativeView
}

host_element! {
    /// A view whose box a renderer of the app's own draws with the GPU,
    /// under its children (`<gpuview>`, TS: `gpuView` of `nsh`), made by
    /// [`gpu_view`] ([`crate::gpu`]).
    GpuView
}

host_element! {
    /// Its children on top of the root view it is in (`<overlay>`, TS:
    /// `Overlay` of `nsh`), made by [`overlay`]: the surface, or the dialog
    /// around it; outside its parent's layout and clipping, while it stays
    /// where it is for everything else (context, events, lifetime).
    Overlay
}

impl ParentElement for Overlay {}
impl ParentElement for ShaderView {}
impl ParentElement for GpuView {}
impl ParentElement for Scroll {}
impl ParentElement for NavStack {}
impl ParentElement for NavPage {}
impl ParentElement for Dialog {}

/// Only iOS shows input accessories (`InputAccessoryView` in `nsh/ios`
/// checks the same): elsewhere the bar keeps no content and takes no room.
fn has_input_accessory() -> bool {
    super::ambient::try_os().unwrap_or_default() == crate::platform::Os::Ios
}

impl ParentElement for InputAccessoryView {
    fn child<M>(mut self, child: impl super::IntoChild<M>) -> Self {
        if has_input_accessory() {
            child.__push_into(&mut self.0.children);
        }
        self
    }

    fn children(mut self, children: impl IntoIterator<Item = impl IntoElement>) -> Self {
        if has_input_accessory() {
            self.0
                .children
                .extend(children.into_iter().map(|c| c.into_element().0));
        }
        self
    }
}

/// An overlay: its children shown on top of the root view it is in (the
/// surface, or the dialog around it), above what that root view shows and
/// the overlays shown before it, while it is in the view (in a region:
/// [`super::If`]). Without an anchor it is laid out as a `position: fixed`
/// box of the root view (`.absolute().inset_0()` covers it); with one
/// ([`Overlay::anchor`], [`Overlay::anchor_point`]) it goes on a side of it
/// and follows it ([`crate::overlay`]).
pub fn overlay() -> Overlay {
    Overlay(ElNode::new(Tag::Overlay))
}

/// A text field.
pub fn input() -> Input {
    Input(ElNode::new(Tag::Input))
}

/// A vertical scroll view ([`Scroll::horizontal`] for a horizontal one).
pub fn scroll() -> Scroll {
    Scroll(ElNode::new(Tag::Scroll))
}

/// A native navigation stack of [`screen`]s: put a screen in to push it,
/// leave it out to pop it. Give each screen a [`Element::key`] (its route)
/// so the screens below keep their state.
///
/// The core's part of `nsh_base::nav_stack`, which apps use.
#[doc(hidden)]
pub fn stack() -> NavStack {
    NavStack(ElNode::new(Tag::Stack))
}

/// A screen of a [`stack`]. What it shows reads its insets below the
/// header ([`super::Scope::insets`]).
///
/// The core's part of `nsh_base::nav_page`, which apps use.
#[doc(hidden)]
pub fn screen() -> NavPage {
    let mut node = ElNode::new(Tag::Screen);
    // Its insets come with this event.
    node.handlers.push((EventKind::Insets, Listener::noop()));
    NavPage(node)
}

/// A modal presenting its children. Put it in the view to present it (in
/// a region: [`super::If`]), leave it out to dismiss it.
///
/// The core's part of `nsh_base::dialog`, which apps use.
#[doc(hidden)]
pub fn modal() -> Dialog {
    let mut node = ElNode::new(Tag::Modal);
    // Its insets (`Scope::insets` inside it) come with this event.
    node.handlers.push((EventKind::Insets, Listener::noop()));
    Dialog(node)
}

/// A bar shown over the keyboard of the inputs whose
/// [`Input::input_accessory`] is `native_id` (iOS's `inputAccessoryView`):
/// as wide as the window and as tall as its content, moving with the
/// keyboard natively. It takes no room where the view places it; off iOS,
/// where there are no input accessories, it is an empty hidden view.
pub fn input_accessory_view(native_id: &str) -> InputAccessoryView {
    let supported = has_input_accessory();
    let tag = if supported {
        Tag::InputAccessory
    } else {
        Tag::View
    };
    let mut node = ElNode::new(tag);
    if supported {
        set(&mut node, Prop::NativeId(Some(native_id.into())));
    } else {
        node.style.value(
            crate::StyleKey::Display,
            crate::PropertyValue::Display(taffy::Display::None),
        );
    }
    InputAccessoryView(node)
}

/// A canvas showing what `painter` recorded (animated values in it move
/// natively). A closure draws in a binding: `canvas(move || draw(theme()))`
/// draws again when what it read changes (a size kept from `on_layout`,
/// the appearance).
pub fn canvas(painter: impl IntoReactive<Painter>) -> CanvasView {
    let mut node = ElNode::new(Tag::Canvas);
    node.bind_attr(painter, |attrs, painter: Painter| {
        let r = attrs.rare_mut();
        r.drawing = Some(Arc::new(painter.drawing));
        r.bound = painter.nodes;
    });
    CanvasView(node)
}

crate::static_reactive!(Painter: Painter, Drawing);

impl CanvasView {
    /// Scales a fitted drawing's natural size by the canvas's resolved
    /// font size (and its enclosing text's font scale) over `base`.
    #[doc(hidden)]
    pub fn scale_by_font_size(mut self, base: Points) -> Self {
        set(&mut self.0, Prop::CanvasFontSize(base));
        self
    }
}

/// An SVG image drawn as authored, in its own colors, as an `<svg>` written
/// inline in a web page draws: `svg(asset!("logo.svg"))`, a URL, a file or
/// the markup itself (`svg(ImageSrc::svg_markup(include_str!("logo.svg")))`).
/// Its `currentColor` is the element's text color (`color`, inherited), so
/// an icon drawn with `stroke="currentColor"` follows the theme and the
/// app's `text-*` classes. It lays out at the SVG's `width` and `height`
/// (else its `viewBox`'s size) where its style sets no size, keeping that
/// aspect ratio where it sets one side, as an image does; its `viewBox`
/// is fitted into the box it gets as its `preserveAspectRatio` says.
///
/// On the native backends it is a canvas of the SVG's shapes, which the
/// platform draws at its device pixels: sharp at every size and scale. Its
/// bytes load as an image's do (the shared loader and its caches); the
/// drawing is parsed once per source and kept in the decoded images'
/// budget (`docs/dev/images.md`), leased while an element shows it. Inline
/// markup and a drawing in memory show in the first frame; others when
/// they load. A source that cannot be drawn draws nothing (logged). The
/// web runtime shows it as an image the browser draws, with its
/// `currentColor` written out as the element's text color.
pub fn svg(src: impl IntoReactive<super::ImageSrc>) -> Svg {
    #[cfg(all(feature = "svg", not(target_arch = "wasm32")))]
    {
        let mut node = ElNode::new(Tag::Canvas);
        let shown = svg_drawing(src);
        node.bind_attr(
            move || shown.get(),
            |attrs, drawing: Option<Arc<crate::canvas::Drawing>>| {
                if drawing.is_some() || attrs.rare.is_some() {
                    attrs.rare_mut().drawing = drawing;
                }
            },
        );
        Svg(node)
    }
    #[cfg(not(all(feature = "svg", not(target_arch = "wasm32"))))]
    {
        let mut node = ElNode::new(Tag::Image);
        node.style.value(
            crate::StyleKey::ObjectFit,
            crate::PropertyValue::ObjectFit(Some(ResizeMode::Contain)),
        );
        node.bind_attr(src, |attrs, src| attrs.rare_mut().src = Some(src));
        // The platform draws it: its `currentColor` is the text color.
        set(
            &mut node,
            Prop::Image(crate::ImageProp::SvgCurrentColor(true)),
        );
        Svg(node)
    }
}

/// The drawing an [`svg`] of `src` shows: here and now when its bytes are
/// in hand (inline markup) or it is in memory, else once it loads. A
/// source that changes drops the load running and the lease of the
/// drawing shown.
#[cfg(all(feature = "svg", not(target_arch = "wasm32")))]
fn svg_drawing(
    src: impl IntoReactive<super::ImageSrc>,
) -> super::reactive::Signal<Option<Arc<Drawing>>> {
    use super::reactive::{SignalEquals, render_effect, signal_with, stored, untracked};
    let src = src.into_reactive();
    let shown = signal_with(None::<Arc<Drawing>>, SignalEquals::Never);
    let lease = stored(crate::image::Lease::none());
    let task = stored(None::<super::Spawned<()>>);
    render_effect(move || {
        let src = match &src {
            super::Reactive::Static(src) => src.clone(),
            super::Reactive::Bound(f) => f(),
        };
        untracked(|| {
            drop(task.replace(None));
            let context = crate::image::loader::context();
            let source = crate::ImageSource {
                uri: src.uri.as_str().into(),
                size: None,
                scales: crate::ImageScales::NONE,
                data: src.data,
            }
            .inline();
            let Some(location) = context.locate(&source) else {
                log::warn!("svg: unsupported source `{}`", source.uri);
                shown.set(None);
                lease.replace(crate::image::Lease::none());
                return;
            };
            if let Some((drawing, source_key, held)) =
                crate::svg::drawings::now_keyed(&location, &context)
            {
                shown.set(Some(drawing));
                lease.replace(held);
                if let Some(refresh) =
                    crate::svg::drawings::revalidate(location, context, source_key)
                {
                    task.replace(Some(super::spawn(async move {
                        if let Some((drawing, held)) = refresh.await {
                            shown.set(Some(drawing));
                            lease.replace(held);
                        }
                    })));
                }
                return;
            }
            let load = crate::svg::drawings::load(location, context);
            task.replace(Some(super::spawn(async move {
                let (drawing, held) = load.await;
                shown.set(Some(drawing));
                lease.replace(held);
            })));
        });
    });
    shown
}

/// A shader view of `tag`, noting that the app uses shaders
/// ([`crate::shader::USE_MARKER`]).
fn shader_view(tag: Tag) -> ShaderView {
    crate::shader::note_use();
    ShaderView(ElNode::new(tag))
}

/// A view whose box a shader draws, under its children: give it the
/// program with [`ShaderView::source`] and its uniforms with
/// [`ShaderView::uniform`]. Without a program it draws nothing of its own.
pub fn shader() -> ShaderView {
    shader_view(Tag::Shader)
}

/// A view whose children draw through a shader: give it the program with
/// [`ShaderView::source`], which reads what they draw with
/// `sample_content`. Without a program the children draw as they are.
pub fn shader_effect() -> ShaderView {
    shader_view(Tag::ShaderEffect)
}

/// A view whose children change through a shader when its
/// [`ShaderView::value`] changes: `sample_from` is a picture of what they
/// drew, `sample_to` what they draw now, `nsh.progress` how far it is.
/// Without a program it cross-fades ([`ShaderView::fallback`]).
pub fn shader_transition() -> ShaderView {
    // The default cross-fade compiles in the core.
    crate::shader::link_compiler();
    shader_view(Tag::ShaderTransition)
}

/// The whole surface drawn through a shader, which reads it with
/// `sample_content`. It takes no space and has no children.
pub fn screen_effect() -> ShaderView {
    shader_view(Tag::ScreenEffect)
}

/// The whole surface changing through a shader when its
/// [`ShaderView::value`] changes, as [`shader_transition`] does for its
/// children. It takes no space and has no children.
pub fn screen_transition() -> ShaderView {
    // The default cross-fade compiles in the core.
    crate::shader::link_compiler();
    shader_view(Tag::ScreenTransition)
}

crate::static_reactive!(crate::shader::Shader: crate::shader::Shader);

/// A value [`ShaderView::uniform`] takes ([`IntoUniform`]).
pub struct Uniform(UniformSource);

enum UniformSource {
    Value(super::Reactive<crate::shader::UniformValue>),
    Animated(super::AnimatedNode),
}

/// What [`ShaderView::uniform`] takes: a number, a color or a list, bound
/// or not, or an animated value (`&AnimatedValue`, `&AnimatedNode`).
pub trait IntoUniform {
    /// As a [`Uniform`].
    fn into_uniform(self) -> Uniform;
}

impl<T: IntoReactive<crate::shader::UniformValue>> IntoUniform for T {
    fn into_uniform(self) -> Uniform {
        Uniform(UniformSource::Value(self.into_reactive()))
    }
}

impl IntoUniform for &super::AnimatedValue {
    fn into_uniform(self) -> Uniform {
        Uniform(UniformSource::Animated(super::Animated::animated_node(
            self,
        )))
    }
}

impl IntoUniform for &super::AnimatedNode {
    fn into_uniform(self) -> Uniform {
        Uniform(UniformSource::Animated(*self))
    }
}
crate::static_reactive!(
    crate::shader::UniformValue: crate::shader::UniformValue,
    f32,
    i32,
    Color,
    Hsla,
    [f32; 2],
    [f32; 3],
    [f32; 4],
    Vec<crate::shader::UniformValue>
);

impl ShaderView {
    /// The device refused this fill's pipeline. Called once for the current
    /// source, with a [message](ShaderErrorEvent::message) (not the driver's diagnostic). Effects and
    /// transitions do not report this event.
    pub fn on_error<M>(self, listener: impl IntoListener<ShaderErrorEvent, M>) -> Self {
        self.listen(
            EventKind::Error,
            listener.into_listener(),
            events::shader_error,
        )
    }

    /// The first frame for the current source was drawn (a `shader()`
    /// fill or a `shader_effect()`). Called once per source; uniform
    /// changes do not repeat it, and a refused pipeline ([`Self::on_error`])
    /// never reports it.
    pub fn on_ready<M>(self, listener: impl IntoListener<(), M>) -> Self {
        self.listen(EventKind::Ready, listener.into_listener(), events::unit)
    }

    /// The program that draws its box, compiled once with
    /// [`Shader::compile`](crate::shader::Shader::compile) (a bound one
    /// draws the new program when it changes).
    pub fn source(self, shader: impl IntoReactive<crate::shader::Shader>) -> Self {
        self.bind_prop(shader, |s| Prop::Shader(Some(s)))
    }

    /// Sets the member `name` of the shader's `struct Uniforms` to `value`
    /// ([`IntoUniform`]): a number, a color or a list (a vector, an array of
    /// `vec4f`), which a bound value (`move || …`) sets again when it
    /// changes; or an animated value (`&wave`, a number, or colors for a
    /// `vec3f` / `vec4f`), which the platform writes on every frame it
    /// changes, without the engine (one whose owner is gone counts as 0).
    pub fn uniform(mut self, name: &str, value: impl IntoUniform) -> Self {
        let name: Arc<str> = name.into();
        let value = match value.into_uniform().0 {
            UniformSource::Value(value) => value,
            UniformSource::Animated(node) => {
                let value = match node.live() {
                    Some(node) => {
                        let id = node.id();
                        self.0.attrs.rare_mut().bound.push(node);
                        crate::shader::UniformValue::Animated(id)
                    }
                    None => crate::shader::UniformValue::Number(0.0),
                };
                super::Reactive::Static(value)
            }
        };
        self.0.bind_attr(value, move |attrs, value| {
            let Some(uniforms) = attrs.props.iter_mut().find_map(|p| match p {
                Prop::Uniforms(u) => Some(u),
                _ => None,
            }) else {
                attrs
                    .props
                    .push(Prop::Uniforms(crate::shader::ShaderUniforms(vec![(
                        name.clone(),
                        value,
                    )])));
                return;
            };
            match uniforms.0.iter_mut().find(|(n, _)| *n == name) {
                Some(entry) => entry.1 = value,
                None => uniforms.0.push((name.clone(), value)),
            }
        });
        self
    }

    /// Stops its clock (`nsh.time` keeps its value), or starts it again.
    pub fn paused(self, paused: impl IntoReactive<bool>) -> Self {
        self.bind_prop(paused, Prop::ShaderPaused)
    }

    /// An effect's `nsh.progress`, a fraction (a bound one sets it again
    /// when it changes).
    pub fn progress(self, progress: impl IntoReactive<Percentage>) -> Self {
        self.bind_prop(progress, |p| {
            Prop::ShaderProgress(crate::shader::ShaderProgress::Number(p))
        })
    }

    /// An effect's `nsh.progress` moved by an animated value, which the
    /// platform writes on every frame it changes, without the engine.
    pub fn animated_progress(mut self, value: &impl super::Animated) -> Self {
        let progress = match value.animated_node().live() {
            Some(node) => {
                let id = node.id();
                self.0.attrs.rare_mut().bound.push(node);
                crate::shader::ShaderProgress::Animated(id)
            }
            None => crate::shader::ShaderProgress::Number(Percentage(0.0)),
        };
        self.set(Prop::ShaderProgress(progress))
    }

    /// How far beyond its box, in points, an effect or a transition draws
    /// and its pictures reach (`maxSampleOffset`).
    pub fn max_sample_offset(self, offset: Points) -> Self {
        self.set(Prop::MaxSampleOffset(offset))
    }

    /// The fraction of the device's pixels per point a `shader_view`'s
    /// frames are rendered at (above 0, at most 1; 1 by default), stretched
    /// over the box (`renderScale`): a soft background at half the pixels
    /// costs the GPU about a quarter. Effects and transitions ignore it.
    pub fn render_scale(self, scale: impl IntoReactive<f32>) -> Self {
        self.bind_prop(scale, Prop::ShaderRenderScale)
    }

    /// Caps how often a time-driven shader redraws, in frames per second.
    /// A nonpositive or nonfinite rate restores the display rate.
    /// Changes to the size, uniforms and pictures still draw immediately.
    pub fn frame_rate(self, hz: impl IntoReactive<f32>) -> Self {
        self.bind_prop(hz, Prop::ShaderFrameRate)
    }

    /// A transition's value: when it changes, the transition runs (not for
    /// the first one).
    pub fn value(self, value: impl IntoReactive<crate::shader::TransitionKey>) -> Self {
        self.bind_prop(value, |v| Prop::TransitionValue(Some(v)))
    }

    /// How long a transition runs (300 ms by default).
    pub fn duration(self, duration: std::time::Duration) -> Self {
        self.set(Prop::TransitionDuration(Some(
            duration.as_secs_f32() * 1000.0,
        )))
    }

    /// What a transition without a program runs: a cross-fade (the
    /// default) or nothing.
    pub fn fallback(self, fallback: crate::TransitionFallback) -> Self {
        self.set(Prop::TransitionFallback(fallback))
    }
}

crate::static_reactive!(crate::shader::TransitionKey: crate::shader::TransitionKey);

/// A web view loading `url` (a bound one loads again when it changes).
pub fn web_view(url: impl IntoReactive<String>) -> WebView {
    WebView(ElNode::new(Tag::WebView)).bind_prop(url, |url: String| {
        Prop::Native(NativeProp::Source(WebSource::Uri(url.into())))
    })
}

/// A web view showing the page `html`, its relative links resolved against
/// `base_url` (TS: `html` and `baseUrl`).
pub fn web_view_html(html: impl IntoReactive<String>, base_url: Option<&str>) -> WebView {
    WebView(ElNode::new(Tag::WebView)).html(html, base_url)
}

/// A video playing the file or stream at `url` (a bound one plays the new
/// one when it changes).
pub fn video(url: impl IntoReactive<String>) -> Video {
    Video(ElNode::new(Tag::Video)).bind_prop(url, |url: String| {
        Prop::Native(NativeProp::Source(WebSource::Uri(url.into())))
    })
}

/// A view whose box a renderer of the app's own draws with the GPU, under
/// its children: give it the renderer with `nsh-gpu`'s `GpuViewExt::renderer`
/// (or one a UI set registered, [`GpuView::renderer_named`]) and its props
/// with [`GpuView::prop`]. Without a renderer it draws nothing of its own.
pub fn gpu_view() -> GpuView {
    GpuView(ElNode::new(Tag::GpuView))
}

/// The embedder's native component registered as `name`.
pub fn native(name: &str) -> NativeView {
    NativeView(ElNode::new(Tag::Native)).set(Prop::Component(name.into()))
}

impl Input {
    /// The text, when the component controls it (update it from
    /// [`Self::on_change`]).
    pub fn value(mut self, text: impl IntoReactive<String>) -> Self {
        match text.into_reactive() {
            Reactive::Static(text) => set_in(&mut self.0.attrs.props, Prop::Value(text)),
            Reactive::Bound(text) => self.0.bound_attrs.push(BoundAttrs::Value(text)),
        }
        self
    }

    /// The first text, when the input keeps its own.
    pub fn default_value(self, text: impl IntoReactive<String>) -> Self {
        self.bind_prop(text, |text: String| Prop::DefaultValue(text))
    }

    /// Shown while it is empty.
    pub fn placeholder(self, text: impl IntoReactive<String>) -> Self {
        self.bind_prop(text, |text: String| Prop::Placeholder(text))
    }

    /// The placeholder's color (`cx.color(theme.muted_foreground)`).
    pub fn placeholder_color(self, color: impl IntoReactive<Hsla>) -> Self {
        self.bind_prop(color, |color: Hsla| {
            Prop::PlaceholderColor(Some(color.into()))
        })
    }

    /// The selection highlight's color (on iOS also the caret's, unless
    /// [`Self::caret_color`] is set: UIKit tints both with one).
    pub fn selection_color(self, color: impl IntoReactive<Hsla>) -> Self {
        self.bind_prop(color, |color: Hsla| {
            Prop::SelectionColor(Some(color.into()))
        })
    }

    /// The caret's color.
    pub fn caret_color(self, color: impl IntoReactive<Hsla>) -> Self {
        self.bind_prop(color, |color: Hsla| Prop::CaretColor(Some(color.into())))
    }

    /// Hides what is typed (passwords; TS: `masked`).
    pub fn masked(self, secure: impl IntoReactive<bool>) -> Self {
        self.bind_prop(secure, |secure: bool| Prop::Secure(secure))
    }

    /// The software keyboard's layout.
    pub fn keyboard_type(self, kind: impl IntoReactive<KeyboardType>) -> Self {
        self.bind_prop(kind, |kind: KeyboardType| Prop::KeyboardType(kind))
    }

    /// The software keyboard's light or dark look (iOS; TS:
    /// `ios={{ keyboardAppearance }}`).
    pub fn keyboard_appearance(self, appearance: impl IntoReactive<KeyboardAppearance>) -> Self {
        self.bind_prop(appearance, |appearance: KeyboardAppearance| {
            Prop::KeyboardAppearance(appearance)
        })
    }

    /// The return key's label.
    pub fn return_key_type(self, kind: impl IntoReactive<ReturnKeyType>) -> Self {
        self.bind_prop(kind, |kind: ReturnKeyType| Prop::ReturnKeyType(kind))
    }

    /// Automatic capitals.
    pub fn auto_capitalize(self, mode: impl IntoReactive<AutoCapitalize>) -> Self {
        self.bind_prop(mode, |mode: AutoCapitalize| Prop::AutoCapitalize(mode))
    }

    /// The system's corrections (default on): spelling and, on iOS and
    /// macOS, smart quotes, dashes and text replacement.
    pub fn auto_correct(self, on: impl IntoReactive<bool>) -> Self {
        self.bind_prop(on, |on: bool| Prop::AutoCorrect(on))
    }

    /// What it holds, for autofill and suggestions.
    pub fn auto_fill(self, kind: impl IntoReactive<AutoFill>) -> Self {
        self.bind_prop(kind, |kind: AutoFill| Prop::AutoFill(kind))
    }

    /// Several lines, growing with the text (return adds a line).
    pub fn multiline(self, multiline: impl IntoReactive<bool>) -> Self {
        self.bind_prop(multiline, |multiline: bool| Prop::Multiline(multiline))
    }

    /// Whether a multiline input's scroll bar shows (default yes): the
    /// platform's indicator, or the app's built-in bar once it set one; or
    /// a built-in bar of this input's own theme (TS `scrollbar={theme}`:
    /// `nsh_base::ScrollbarTheme` converts into a setting). The built-in
    /// bar lies over the input's frame, padding included, while the text
    /// stays in the content box.
    pub fn scrollbar(self, setting: impl IntoReactive<crate::ScrollbarSetting>) -> Self {
        self.bind_prop(setting, Prop::Scrollbar)
    }

    /// At most `length` characters, counted as Unicode scalar values
    /// (Rust's `char`; an emoji such as 😀 is one) on every platform. A
    /// longer paste goes in cut to what fits, between user-perceived
    /// characters.
    pub fn max_length(self, length: impl IntoReactive<u32>) -> Self {
        self.bind_prop(length, |length: u32| Prop::MaxLength(Some(length)))
    }

    /// The text can be selected and copied but not changed.
    pub fn readonly(self, readonly: impl IntoReactive<bool>) -> Self {
        self.bind_prop(readonly, |readonly: bool| Prop::Readonly(readonly))
    }

    /// What return does (`submitBehavior`; default: submit and unfocus for
    /// one line, a line break for several).
    pub fn submit_behavior(self, behavior: impl IntoReactive<SubmitBehavior>) -> Self {
        self.bind_prop(behavior, |behavior: SubmitBehavior| {
            Prop::SubmitBehavior(Some(behavior))
        })
    }

    /// What a paste does (`pasteBehavior`; default: insert its text).
    /// [`Self::on_paste`] hears what was pasted either way.
    pub fn paste_behavior(self, behavior: impl IntoReactive<PasteBehavior>) -> Self {
        self.bind_prop(behavior, Prop::PasteBehavior)
    }

    /// Reads pasted files of at most `bytes` bytes (`pasteMaxSize`); a
    /// larger one reaches [`Self::on_paste`] in
    /// [`PasteEvent::too_large`], its name, type and size only. Default:
    /// every file is read.
    pub fn paste_max_size(self, bytes: impl IntoReactive<u64>) -> Self {
        self.bind_prop(bytes, |bytes: u64| Prop::PasteMaxSize(Some(bytes)))
    }

    /// The user pasted: the text, the files with their bytes (a
    /// screenshot) and local files' URLs, before the text it inserts is
    /// reported.
    pub fn on_paste<M>(self, listener: impl IntoListener<PasteEvent, M>) -> Self {
        self.listen(EventKind::Paste, listener.into_listener(), events::paste)
    }

    /// Focused when it appears.
    pub fn auto_focus(self, focus: impl IntoReactive<bool>) -> Self {
        self.bind_prop(focus, |focus: bool| Prop::AutoFocus(focus))
    }

    /// Selects the whole text when the input takes the focus (TS:
    /// `selectTextOnFocus`); a click that drags or extends a selection keeps
    /// the user's.
    pub fn select_text_on_focus(self, select: impl IntoReactive<bool>) -> Self {
        self.bind_prop(select, |select: bool| Prop::SelectTextOnFocus(select))
    }

    /// The caret is drawn (default yes; TS: `caret`).
    pub fn caret(self, caret: impl IntoReactive<bool>) -> Self {
        self.bind_prop(caret, |caret: bool| Prop::Caret(caret))
    }

    /// Shows the input accessory with this `nativeID` over the keyboard
    /// ([`input_accessory_view`]; iOS).
    pub fn input_accessory(self, native_id: impl IntoReactive<String>) -> Self {
        self.bind_prop(native_id, |id: String| {
            Prop::InputAccessoryViewId(Some(id.into()))
        })
    }

    /// Selects `(start, end)` (UTF-16 units; a caret when equal) when the
    /// input is made and whenever the value changes (TS: the controlled
    /// `selectedRange`); the user moves it on from there
    /// ([`Self::on_selection_change`]).
    pub fn selected_range(self, range: impl IntoReactive<(u32, u32)>) -> Self {
        self.bind_prop(range, |(start, end): (u32, u32)| {
            Prop::Selection(start, end)
        })
    }

    /// The text changed (the new text).
    pub fn on_change<M>(self, listener: impl IntoListener<str, M>) -> Self {
        self.listen(
            EventKind::ChangeText,
            listener.into_listener(),
            events::text,
        )
    }

    /// The return (enter) key was pressed (the text).
    pub fn on_submit<M>(self, listener: impl IntoListener<str, M>) -> Self {
        self.listen(
            EventKind::SubmitEditing,
            listener.into_listener(),
            events::text,
        )
    }

    /// The selection or caret moved.
    pub fn on_selection_change<M>(self, listener: impl IntoListener<Selection, M>) -> Self {
        self.listen(
            EventKind::SelectionChange,
            listener.into_listener(),
            events::selection,
        )
    }

    /// The caret moved: with the selection, or as the text scrolled or
    /// wrapped again ([`CaretEvent`]: where it is, in the input and in the
    /// root view).
    pub fn on_caret_move<M>(self, listener: impl IntoListener<CaretEvent, M>) -> Self {
        self.listen(
            EventKind::CaretMove,
            listener.into_listener(),
            events::caret,
        )
    }

    /// A key was pressed: the character, `Backspace`, `Enter`, `Escape`,
    /// `ArrowUp` or `ArrowDown`.
    pub fn on_key_press<M>(self, listener: impl IntoListener<str, M>) -> Self {
        self.listen(EventKind::KeyPress, listener.into_listener(), events::key)
    }

    /// An input method's composition started, changed or ended (the text
    /// being composed, empty once it ends): the text is the input's only
    /// once committed, reported by [`Self::on_change`] first.
    pub fn on_composition_change<M>(self, listener: impl IntoListener<Composition, M>) -> Self {
        self.listen(
            EventKind::CompositionChange,
            listener.into_listener(),
            events::composition,
        )
    }

    /// The text's size changed (multiline inputs growing).
    pub fn on_content_size_change<M>(self, listener: impl IntoListener<Size<Points>, M>) -> Self {
        self.listen(
            EventKind::ContentSizeChange,
            listener.into_listener(),
            events::size,
        )
    }
}

impl Scroll {
    /// Scrolls horizontally.
    pub fn horizontal(self) -> Self {
        self.set(Prop::Horizontal(true))
    }

    /// Whether the scroll indicator shows (default yes); or a built-in bar
    /// of this view's own theme (TS `scrollbar={theme}`:
    /// `nsh_base::ScrollbarTheme` converts into a setting).
    pub fn scrollbar(self, setting: impl IntoReactive<crate::ScrollbarSetting>) -> Self {
        self.bind_prop(setting, Prop::Scrollbar)
    }

    /// Pinch zoom between `min` and `max`.
    pub fn zoom_range(self, min: f32, max: f32) -> Self {
        self.set(Prop::Scroll(ScrollProp::MinZoom(min)))
            .set(Prop::Scroll(ScrollProp::MaxZoom(max)))
    }

    /// The zoom.
    pub fn zoom(self, scale: impl IntoReactive<f32>) -> Self {
        self.bind_prop(scale, |scale: f32| Prop::Scroll(ScrollProp::Zoom(scale)))
    }

    /// Pinches may go past the zoom limits and spring back (default yes;
    /// TS: `bouncesZoom`).
    pub fn bounces_zoom(self, bounces: impl IntoReactive<bool>) -> Self {
        self.bind_prop(bounces, |bounces: bool| {
            Prop::Scroll(ScrollProp::BouncesZoom(bounces))
        })
    }

    /// The user can pinch to zoom (default yes; TS: `zoomable`).
    pub fn zoomable(self, enabled: impl IntoReactive<bool>) -> Self {
        self.bind_prop(enabled, |enabled: bool| {
            Prop::Scroll(ScrollProp::Pinch(enabled))
        })
    }

    /// Content smaller than the view sits in its center (zoomed images).
    pub fn center_content(self, center: impl IntoReactive<bool>) -> Self {
        self.bind_prop(center, |center: bool| {
            Prop::Scroll(ScrollProp::CenterContent(center))
        })
    }
}

impl super::Scrollable for Scroll {}

impl NavPage {
    fn header_item(mut self, slot: HeaderSlot, key: &'static str, item: impl IntoElement) -> Self {
        let mut node = ElNode::new(Tag::HeaderItem);
        node.key = Some(key.into());
        set(&mut node, Prop::HeaderSlot(slot));
        node.children.push(item.into_element().0);
        self.0.children.push(node);
        self
    }

    /// The header's title.
    pub fn title(self, title: impl IntoReactive<super::SharedString>) -> Self {
        self.bind_prop(title, |t| {
            Prop::Screen(ScreenProp::Title(Some(Arc::from(t.as_str()))))
        })
    }

    /// The scope of the shared element keys on the page (TS:
    /// `sharedScope`), as [`super::View::shared_scope`] sets it: with
    /// `animation="shared"` its heroes grow out of the views of their keys
    /// in that scope on the page below, and a zoom transition zooms from
    /// the view of its key in it.
    pub fn shared_scope(self, scope: impl IntoReactive<Option<Arc<str>>>) -> Self {
        self.bind_prop(scope, Prop::SharedScope)
    }

    /// Whether the header shows (default true).
    pub fn header_visible(self, shown: impl IntoReactive<bool>) -> Self {
        self.bind_prop(shown, |v| Prop::Screen(ScreenProp::HeaderVisible(v)))
    }

    /// Whether the system tab bar leaves while this page is on top (default
    /// false), moving with the transition (iOS and Android).
    pub fn hides_bottom_bar_when_pushed(self, hides: impl IntoReactive<bool>) -> Self {
        self.bind_prop(hides, |v| {
            Prop::Screen(ScreenProp::HidesBottomBarWhenPushed(v))
        })
    }

    /// The opaque background in the window's color under the page's content
    /// (the desktops; on by default). Off, what is under the stack shows
    /// through the page (TS: `contentBackground`).
    pub fn content_background(self, content_background: impl IntoReactive<bool>) -> Self {
        self.bind_prop(content_background, |v| {
            Prop::Screen(ScreenProp::ContentBackground(v))
        })
    }

    /// The orientations the screen may take while the page is shown (iOS
    /// and Android; default: the app's). Of the pages displayed, the one
    /// shown most recently with a setting decides.
    pub fn supported_orientations(
        self,
        orientations: impl IntoIterator<Item = Orientation>,
    ) -> Self {
        let bits = orientations.into_iter().fold(0, |bits, o| bits | o.bits());
        self.set(Prop::Screen(ScreenProp::Orientations(bits)))
    }

    /// A large title (iOS); the content scrolls under the header.
    pub fn header_large_title(self, large: impl IntoReactive<bool>) -> Self {
        self.bind_prop(large, |v| Prop::Screen(ScreenProp::HeaderLargeTitle(v)))
    }

    /// The content extends under the header.
    pub fn header_transparent(self, transparent: impl IntoReactive<bool>) -> Self {
        self.bind_prop(transparent, |v| {
            Prop::Screen(ScreenProp::HeaderTransparent(v))
        })
    }

    /// The hairline under the header (iOS; on by default, as UIKit's opaque
    /// bars draw it). Off matches iOS 26's bars, which separate the
    /// content by the scroll edge effect instead (TS: `headerShadowVisible`).
    pub fn header_shadow_visible(self, visible: impl IntoReactive<bool>) -> Self {
        self.bind_prop(visible, |v| {
            Prop::Screen(ScreenProp::HeaderShadowVisible(v))
        })
    }

    /// Where the title sits in the header (TS: `headerTitleAlign`): at the
    /// start (the default) or centered. Android's header follows it; iOS's
    /// system bar always centers the title and ignores the value.
    pub fn header_title_align(self, align: impl IntoReactive<HeaderTitleAlign>) -> Self {
        self.bind_prop(align, |a| Prop::Screen(ScreenProp::HeaderTitleAlign(a)))
    }

    /// With [`Self::header_transparent`], the header stays clear while the
    /// content rests at its top and shows its background (the platform's
    /// default, or [`Self::header_style_with`]'s color) once the content
    /// scrolls under it (iOS and Android; off by default; TS:
    /// `headerBackgroundOnScroll`).
    pub fn header_background_on_scroll(self, on: impl IntoReactive<bool>) -> Self {
        self.bind_prop(on, |v| {
            Prop::Screen(ScreenProp::HeaderBackgroundOnScroll(v))
        })
    }

    /// The header's colors: `backgroundColor`, `color` (the title's) and
    /// `tintColor` (the buttons'), as [`super::Style::from_decls`] makes
    /// them (TS: `headerStyle`); a style of typed styles applies as
    /// [`Self::header_style_with`]'s do.
    pub fn header_style(mut self, style: impl IntoReactive<super::Style>) -> Self {
        let style = match style.into_reactive() {
            // Its bound parts are read in the binding, which follows them.
            super::Reactive::Static(s) if s.1.is_bound() => {
                super::Reactive::Bound(std::rc::Rc::new(move || s.clone()))
            }
            style => style,
        };
        self.0.bind_attr(style, |a, s: super::Style| {
            set_in(&mut a.props, Prop::HeaderStyle(s.0));
            if !s.1.is_empty() {
                let typed = s.1.resolved();
                let list = (!typed.is_empty()).then(|| std::rc::Rc::new(typed.lower()));
                set_in(&mut a.props, Prop::HeaderClassList(list));
            }
        });
        self
    }

    /// The header's colors as typed styles: the background
    /// ([`super::Styled::bg`]), the title's color
    /// ([`super::Styled::text_color`]) and the buttons'
    /// ([`super::Styled::tint_color`]), theme colors following the
    /// appearance natively (TS: `headerClass`). `f` runs again when what it
    /// reads changes. [`Self::header_style`] wins over it, key by key.
    pub fn header_style_with(
        self,
        f: impl Fn(super::StyleRefinement) -> super::StyleRefinement + 'static,
    ) -> Self {
        let list = move || {
            let style = f(super::StyleRefinement::default()).resolved();
            (!style.is_empty()).then(|| std::rc::Rc::new(style.lower()))
        };
        self.bind_prop(super::Reactive::Bound(std::rc::Rc::new(list)), |list| {
            Prop::HeaderClassList(list)
        })
    }

    /// The label of the back button leading back to this screen (iOS).
    pub fn header_back_title(self, title: impl IntoReactive<super::SharedString>) -> Self {
        self.bind_prop(title, |t| {
            Prop::Screen(ScreenProp::HeaderBackTitle(Some(Arc::from(t.as_str()))))
        })
    }

    /// The trailing header button is UIKit's own, drawn instead of the
    /// `header_right` view (iOS; a press on it presses that view's first
    /// pressable view).
    pub fn header_right_system_item(
        self,
        item: impl IntoReactive<crate::HeaderSystemItem>,
    ) -> Self {
        self.bind_prop(item, |item| {
            Prop::Screen(ScreenProp::HeaderRightSystemItem(Some(item)))
        })
    }

    /// The leading header button is UIKit's own, drawn instead of the
    /// `header_left` view (iOS; a press on it presses that view's first
    /// pressable view).
    pub fn header_left_system_item(self, item: impl IntoReactive<crate::HeaderSystemItem>) -> Self {
        self.bind_prop(item, |item| {
            Prop::Screen(ScreenProp::HeaderLeftSystemItem(Some(item)))
        })
    }

    /// The trailing header button is UIKit's own showing the SF Symbol of
    /// this name, drawn instead of the `header_right` view (iOS; a press on
    /// it presses that view's first pressable view).
    pub fn header_right_symbol(self, name: impl IntoReactive<super::SharedString>) -> Self {
        self.bind_prop(name, |n| {
            Prop::Screen(ScreenProp::HeaderRightSymbol(Some(Arc::from(n.as_str()))))
        })
    }

    /// The leading header button is UIKit's own showing the SF Symbol of
    /// this name, drawn instead of the `header_left` view (iOS; a press on
    /// it presses that view's first pressable view).
    pub fn header_left_symbol(self, name: impl IntoReactive<super::SharedString>) -> Self {
        self.bind_prop(name, |n| {
            Prop::Screen(ScreenProp::HeaderLeftSymbol(Some(Arc::from(n.as_str()))))
        })
    }

    /// The trailing header buttons are UIKit's own (`ios={{
    /// headerRightItems }}`): a non-empty list wins over
    /// [`Self::header_right_system_item`] / [`Self::header_right_symbol`]
    /// and leaves the `header_right` view out of the iOS bar. Empty is
    /// unset. Each item's [`super::header::HeaderItem::on_press`] and its
    /// menu items' [`super::desktop::MenuItem::on_select`] run when the
    /// platform reports their ids as the root's [`EventKind::Menu`].
    pub fn header_right_items(
        self,
        items: impl IntoReactive<Vec<super::header::HeaderItem>>,
    ) -> Self {
        self.bind_prop(items, |items| {
            Prop::Screen(ScreenProp::HeaderRightItems(super::header::register(items)))
        })
    }

    /// The leading header buttons are UIKit's own (`ios={{ headerLeftItems
    /// }}`), after the back button when one shows: as
    /// [`Self::header_right_items`], a non-empty list wins over
    /// [`Self::header_left_system_item`] / [`Self::header_left_symbol`] and
    /// leaves the `header_left` view out of the iOS bar.
    pub fn header_left_items(
        self,
        items: impl IntoReactive<Vec<super::header::HeaderItem>>,
    ) -> Self {
        self.bind_prop(items, |items| {
            Prop::Screen(ScreenProp::HeaderLeftItems(super::header::register(items)))
        })
    }

    /// The page zooms in from, and back into, the shared element `key`
    /// showing on the pages below it (`ios={{ zoomTransition }}`: UIKit's
    /// `preferredTransition = .zoom`, iOS 18+, with its swipe back and
    /// pinch following the finger). Elsewhere, on older iOS or with no
    /// such view showing, the page moves with its animation.
    pub fn ios_zoom_transition(self, key: impl IntoReactive<Option<Arc<str>>>) -> Self {
        self.bind_prop(key, |k| Prop::Screen(ScreenProp::ZoomTransition(k)))
    }

    /// Whether the back button shows (default true).
    pub fn header_back_visible(self, visible: impl IntoReactive<bool>) -> Self {
        self.bind_prop(visible, |v| Prop::Screen(ScreenProp::HeaderBackVisible(v)))
    }

    /// The interactive back gesture pops (iOS swipe back, Android
    /// predictive back); the back buttons pop either way (default true).
    pub fn pop_on_swipe(self, enabled: impl IntoReactive<bool>) -> Self {
        self.bind_prop(enabled, |v| Prop::Screen(ScreenProp::PopOnSwipe(v)))
    }

    /// The back buttons and the swipe back pop the screen (default true);
    /// false keeps it, reporting [`Self::on_back_press`] instead. Decided
    /// natively when the system asks, so set it before the user acts.
    pub fn pop_on_back(self, pop: impl IntoReactive<bool>) -> Self {
        self.bind_prop(pop, |v| Prop::Screen(ScreenProp::PopOnBack(v)))
    }

    /// How the screen enters and leaves (default
    /// [`ScreenAnimation::Default`]: the system's transition on mobile, no
    /// animation on desktop).
    pub fn animation(self, animation: impl IntoReactive<ScreenAnimation>) -> Self {
        self.bind_prop(animation, |a| Prop::Screen(ScreenProp::Animation(a)))
    }

    /// The program it comes and goes through instead of its
    /// [`Self::animation`] (TS: `transitionShader`); `None` (a binding can
    /// go back to it) leaves the change to the animation.
    pub fn transition_shader(
        self,
        shader: impl IntoReactive<Option<crate::shader::TransitionShader>>,
    ) -> Self {
        self.bind_prop(shader, |s: Option<crate::shader::TransitionShader>| {
            crate::shader::note_use();
            Prop::TransitionShader(s.map(Into::into))
        })
    }

    /// What the status bar shows while the screen is up (iOS and Android;
    /// TS: `statusBar`): over the screens below it and the app's default,
    /// field by field, as a view controller's `preferredStatusBarStyle`.
    pub fn status_bar(self, setting: impl IntoReactive<StatusBarSetting>) -> Self {
        self.bind_prop(setting, |s| Prop::Screen(ScreenProp::StatusBar(Some(s))))
    }

    /// An element at the header's start (instead of the back button).
    pub fn header_left(self, item: impl IntoElement) -> Self {
        self.header_item(HeaderSlot::Left, "header-left", item)
    }

    /// An element at the header's end.
    pub fn header_right(self, item: impl IntoElement) -> Self {
        self.header_item(HeaderSlot::Right, "header-right", item)
    }

    /// An element replacing the title.
    pub fn header_title(self, item: impl IntoElement) -> Self {
        self.header_item(HeaderSlot::Title, "header-title", item)
    }

    /// The app's header on platforms without a system header (desktops,
    /// the web): placed at the top of the screen, as wide as it and as tall
    /// as it lays out, with the content below it (TS: `header`).
    pub fn header(self, item: impl IntoElement) -> Self {
        self.header_item(HeaderSlot::Header, "header", item)
    }

    /// The user popped the screen natively (back button, swipe): leave it
    /// out of the view (its region).
    pub fn on_dismiss<M>(self, listener: impl IntoListener<(), M>) -> Self {
        self.listen(EventKind::Dismiss, listener.into_listener(), events::unit)
    }

    /// The user pressed back on the screen (every back press, whether or
    /// not [`Self::pop_on_back`] let it pop).
    pub fn on_back_press<M>(self, listener: impl IntoListener<(), M>) -> Self {
        self.listen(
            EventKind::BackRequest,
            listener.into_listener(),
            events::unit,
        )
    }

    /// The screen started to come in or go (TS: `onTransitionStart`); the
    /// listener gets `closing`: true when it goes (popped, or a back
    /// gesture began).
    pub fn on_transition_start<M>(self, listener: impl IntoListener<bool, M>) -> Self {
        self.listen(
            EventKind::TransitionStart,
            listener.into_listener(),
            events::transition_closing,
        )
    }

    /// The screen's motion ended (TS: `onTransitionEnd`), with `closing`.
    pub fn on_transition_end<M>(self, listener: impl IntoListener<bool, M>) -> Self {
        self.listen(
            EventKind::TransitionEnd,
            listener.into_listener(),
            events::transition_closing,
        )
    }

    /// The user let a back gesture go without popping the screen, which
    /// stays (TS: `onGestureCancel`), with `closing` (true).
    pub fn on_gesture_cancel<M>(self, listener: impl IntoListener<bool, M>) -> Self {
        self.listen(
            EventKind::GestureCancel,
            listener.into_listener(),
            events::transition_closing,
        )
    }
}

impl Overlay {
    /// Places it against a reactive anchor: a node, its content bounds, a
    /// root-view point, or no anchor. The core follows and places it.
    pub fn anchor_target(self, anchor: impl IntoReactive<OverlayAnchor>) -> Self {
        self.bind_prop(anchor, |a| Prop::Overlay(OverlayProp::Anchor(a)))
    }

    /// Places it against the element carrying `anchor` (rendered before
    /// it), following it as it moves: on the [`Self::placement`] side, on
    /// the other when only that one has room, kept inside the safe area.
    pub fn anchor(self, anchor: &super::ElementRef) -> Self {
        let anchor = *anchor;
        self.bind_prop(
            move || match anchor.node() {
                Some(id) => OverlayAnchor::Node(id),
                None => OverlayAnchor::None,
            },
            |a| Prop::Overlay(OverlayProp::Anchor(a)),
        )
    }

    /// Lays the element carrying `cover`, inside it, over its anchor (a
    /// select's selected item over the trigger) instead of placing it on
    /// a side ([`crate::overlay::OverlayConfig::cover`]). A ref is not
    /// tracked: `shown` (tracked) says when that element is rendered, as
    /// its `on_layout` can tell.
    pub fn cover(self, cover: &super::ElementRef, shown: impl Fn() -> bool + 'static) -> Self {
        let cover = *cover;
        self.bind_prop(
            move || if shown() { cover.node() } else { None },
            |id| Prop::Overlay(OverlayProp::Cover(id)),
        )
    }

    /// Places it beside the element carrying `anchor`, outside the edges
    /// of the one carrying `edges` (the menu around it), as a submenu
    /// beside its row ([`OverlayAnchor::Beside`]).
    pub fn anchor_beside(self, anchor: &super::ElementRef, edges: &super::ElementRef) -> Self {
        let (anchor, edges) = (*anchor, *edges);
        self.bind_prop(
            move || match (anchor.node(), edges.node()) {
                (Some(node), Some(edges)) => OverlayAnchor::Beside { node, edges },
                (Some(id), None) => OverlayAnchor::Node(id),
                _ => OverlayAnchor::None,
            },
            |a| Prop::Overlay(OverlayProp::Anchor(a)),
        )
    }

    /// Places it against what the element carrying `anchor` draws: the box
    /// around its children, so a trigger in a wrapper its parent stretches
    /// is placed against what shows ([`OverlayAnchor::Content`]). A ref a
    /// component gives its slot goes by the app's element's own box,
    /// whether a TSX or a Rust app filled the slot.
    pub fn anchor_content(self, anchor: &super::ElementRef) -> Self {
        let anchor = *anchor;
        self.bind_prop(
            move || match anchor.node() {
                Some(id) => OverlayAnchor::Content(id),
                None => OverlayAnchor::None,
            },
            |a| Prop::Overlay(OverlayProp::Anchor(a)),
        )
    }

    /// Places it against a point of the root view (a touch's `page`: a
    /// menu where the pointer is).
    pub fn anchor_point(self, point: impl IntoReactive<Point<Points>>) -> Self {
        self.bind_prop(point, |p| {
            Prop::Overlay(OverlayProp::Anchor(OverlayAnchor::Point(p)))
        })
    }

    /// Places it against a box of the root view: an input's caret
    /// ([`CaretEvent::page_bounds`]), where suggestions for what is being
    /// typed open.
    pub fn anchor_bounds(self, bounds: impl IntoReactive<Bounds<Points>>) -> Self {
        self.bind_prop(bounds, |b| {
            Prop::Overlay(OverlayProp::Anchor(OverlayAnchor::Bounds(b)))
        })
    }

    /// Places it against `anchor`, which may change from one kind to
    /// another while it is shown: a context menu opened below its trigger
    /// and then, by a secondary click, at the pointer.
    pub fn anchor_to(self, anchor: impl IntoReactive<OverlayAnchor>) -> Self {
        self.bind_prop(anchor, |a| Prop::Overlay(OverlayProp::Anchor(a)))
    }

    /// Internal (components): places it against `target` when set and mounted,
    /// otherwise against what `trigger` draws ([`OverlayAnchor::Content`]),
    /// and treats only `trigger` (not an external `target`) as inside for
    /// `onPressOutside`.
    #[doc(hidden)]
    pub fn anchor_or_trigger(
        self,
        target: impl IntoReactive<Option<super::ElementTarget>>,
        trigger: &super::ElementRef,
    ) -> Self {
        let target = target.into_reactive();
        let fallback = *trigger;
        let trigger = *trigger;
        self.bind_prop(
            move || match target.get().and_then(|t| t.node()) {
                Some(id) => OverlayAnchor::Node(id),
                None => fallback
                    .node()
                    .map_or(OverlayAnchor::None, OverlayAnchor::Content),
            },
            |a| Prop::Overlay(OverlayProp::Anchor(a)),
        )
        .bind_prop(
            move || Some(trigger.node()),
            |t| Prop::Overlay(OverlayProp::Trigger(t)),
        )
    }

    /// The side of the anchor it goes on (default below).
    pub fn placement(self, placement: impl IntoReactive<Placement>) -> Self {
        self.bind_prop(placement, |p| Prop::Overlay(OverlayProp::Placement(p)))
    }

    /// How it lines up with the anchor along that side (default centered).
    pub fn align(self, align: impl IntoReactive<Align>) -> Self {
        self.bind_prop(align, |a| Prop::Overlay(OverlayProp::Align(a)))
    }

    /// The gap between the anchor and it.
    pub fn offset(self, offset: impl IntoReactive<Points>) -> Self {
        self.bind_prop(offset, |o| Prop::Overlay(OverlayProp::Offset(o)))
    }

    /// The distance it keeps from the edges of the safe area.
    pub fn margin(self, margin: impl IntoReactive<Points>) -> Self {
        self.bind_prop(margin, |m| Prop::Overlay(OverlayProp::Margin(m)))
    }

    /// A press went down outside it, its anchor and the overlays inside it
    /// (where, in the root view). Closing is the listener's: leave it out
    /// of the view.
    pub fn on_press_outside<M>(self, listener: impl IntoListener<Point<Points>, M>) -> Self {
        self.listen(
            EventKind::PressOutside,
            listener.into_listener(),
            events::page_point,
        )
    }

    /// Internal (components): [`Self::on_press_outside`] leaves it open
    /// (a `Popover` or `Menu` with `closeOnPressOutside={false}`), so a
    /// secondary click outside it still opens the menu it asks for.
    #[doc(hidden)]
    pub fn pass_secondary_press(self, pass: impl IntoReactive<bool>) -> Self {
        self.bind_prop(pass, |p| Prop::Overlay(OverlayProp::PassSecondaryPress(p)))
    }

    /// While `closing` (kept mounted while its exit animation runs),
    /// [`Self::on_cancel`] hears no Escape or back and
    /// [`Self::on_press_outside`] hears no presses outside: they go to
    /// what is under it, as if it were gone. Default `false`.
    pub fn closing(self, closing: impl IntoReactive<bool>) -> Self {
        self.bind_prop(closing, |c| Prop::Overlay(OverlayProp::Closing(c)))
    }

    /// Internal (components): [`Self::on_cancel`] hears Escape but not the
    /// back button or VoiceOver's escape gesture (a toast stack, which the
    /// app shows by itself): they go to what is under it, as if it were not
    /// shown.
    #[doc(hidden)]
    pub fn escape_only(self, escape_only: impl IntoReactive<bool>) -> Self {
        self.bind_prop(escape_only, |e| Prop::Overlay(OverlayProp::EscapeOnly(e)))
    }

    /// Escape or the Android back button, while it is the top overlay
    /// listening in its window (it takes them from those below, the pages
    /// and [`super::on_back_press`]; Escape pressed in another window goes
    /// to that window's). A dialog shown above it takes them first:
    /// it hears them once no dialog is above.
    pub fn on_cancel<M>(self, listener: impl IntoListener<(), M>) -> Self {
        self.listen(EventKind::Cancel, listener.into_listener(), events::unit)
    }

    /// Makes it a hint (a tooltip): shown once the pointer rested on its
    /// anchor (its parent without one) for `delay`, until the pointer
    /// leaves or presses the anchor, on the desktops only, and while the
    /// keyboard focus is on the anchor (or in it, outside an overlay), in
    /// every idiom, until the focus leaves. It binds no key: Escape does
    /// with it shown what it does without it. It is placed
    /// against the anchor and should not take the pointer
    /// ([`super::Styled::pointer_events`] none). [`Self::hint_open`] decides
    /// instead of the pointer.
    pub fn hint(self, delay: impl IntoReactive<std::time::Duration>) -> Self {
        self.bind_prop(delay, |d| Prop::Overlay(OverlayProp::Hint(Some(d))))
    }

    /// A hint shown (`Some(true)`) or hidden (`Some(false)`) whatever the
    /// pointer does: its owner follows [`Self::on_hint_show`] /
    /// [`Self::on_hint_hide`] (a `Tooltip` controlled by the app). `None`:
    /// the pointer decides.
    pub fn hint_open(self, open: impl IntoReactive<Option<bool>>) -> Self {
        self.bind_prop(open, |o| Prop::Overlay(OverlayProp::Open(o)))
    }

    /// The pointer rested on a hint's anchor for its delay, or the
    /// keyboard focus came to it: it asks to show (and shows, unless
    /// [`Self::hint_open`] decides), with why.
    pub fn on_hint_show<M>(self, listener: impl IntoListener<HintReason, M>) -> Self {
        self.listen(
            EventKind::Show,
            listener.into_listener(),
            events::hint_reason,
        )
    }

    /// The pointer left or pressed a hint's anchor, the focus left it or
    /// the hint left the view, after it asked to show: it asks to hide,
    /// with why.
    pub fn on_hint_hide<M>(self, listener: impl IntoListener<HintReason, M>) -> Self {
        self.listen(
            EventKind::Dismiss,
            listener.into_listener(),
            events::hint_reason,
        )
    }

    /// The core placed it against its anchor: the side it went on, its
    /// frame and the room on that side.
    pub fn on_position<M>(self, listener: impl IntoListener<OverlayPosition, M>) -> Self {
        self.listen(
            EventKind::Position,
            listener.into_listener(),
            events::overlay_position,
        )
    }
}

impl Dialog {
    /// How it comes in (default: slides up).
    pub fn animation(self, animation: impl IntoReactive<ModalAnimation>) -> Self {
        self.bind_prop(animation, |animation: ModalAnimation| {
            Prop::Modal(ModalProp::Animation(animation))
        })
    }

    /// The program it comes and goes through instead of its
    /// [`Self::animation`] (TS: `transitionShader`); `None` (a binding can
    /// go back to it) leaves the change to the animation.
    pub fn transition_shader(
        self,
        shader: impl IntoReactive<Option<crate::shader::TransitionShader>>,
    ) -> Self {
        self.bind_prop(shader, |s: Option<crate::shader::TransitionShader>| {
            crate::shader::note_use();
            Prop::TransitionShader(s.map(Into::into))
        })
    }

    /// Full screen, or a sheet (iOS).
    pub fn presentation(self, presentation: impl IntoReactive<ModalPresentation>) -> Self {
        self.bind_prop(presentation, |presentation: ModalPresentation| {
            Prop::Modal(ModalProp::Presentation(presentation))
        })
    }

    /// What the status bar shows while it is presented (iOS and Android;
    /// TS: `statusBar`): over what is below it, field by field.
    pub fn status_bar(self, setting: impl IntoReactive<StatusBarSetting>) -> Self {
        self.bind_prop(setting, |s| Prop::Screen(ScreenProp::StatusBar(Some(s))))
    }

    /// Under the status bar (Android).
    pub fn status_bar_translucent(self, translucent: impl IntoReactive<bool>) -> Self {
        self.bind_prop(translucent, |translucent: bool| {
            Prop::Modal(ModalProp::StatusBarTranslucent(translucent))
        })
    }

    /// The orientations it allows while it is presented (iOS; default:
    /// those of what presents it).
    pub fn supported_orientations(
        self,
        orientations: impl IntoIterator<Item = Orientation>,
    ) -> Self {
        let bits = orientations.into_iter().fold(0, |bits, o| bits | o.bits());
        self.set(Prop::Modal(ModalProp::Orientations(bits)))
    }

    /// Escape and the Android back button close it natively (default
    /// true); either way they report [`Self::on_cancel`].
    pub fn close_on_escape(self, close: impl IntoReactive<bool>) -> Self {
        self.bind_prop(close, |v: bool| Prop::Modal(ModalProp::CloseOnEscape(v)))
    }

    /// A press on a backdrop the platform presents itself (a native
    /// sheet's) closes it (default true); a backdrop the app renders is
    /// the app's to handle.
    pub fn close_on_backdrop_press(self, close: impl IntoReactive<bool>) -> Self {
        self.bind_prop(close, |v: bool| {
            Prop::Modal(ModalProp::CloseOnBackdropPress(v))
        })
    }

    /// Request a dialog zoom from a shared view on iOS 18+.
    pub fn ios_zoom_transition(self, key: impl IntoReactive<Option<Arc<str>>>) -> Self {
        self.bind_prop(key, |k| Prop::Screen(ScreenProp::ZoomTransition(k)))
    }

    /// Swiping a sheet down closes it natively (default true).
    pub fn close_on_swipe(self, close: impl IntoReactive<bool>) -> Self {
        self.bind_prop(close, |v: bool| Prop::Modal(ModalProp::CloseOnSwipe(v)))
    }

    /// Internal (components): it is on its way out, kept mounted while its
    /// component's own exit motion runs (`nsh-base`'s `Sheet`): the web
    /// player keeps no history entry for it from then on.
    #[doc(hidden)]
    pub fn closing(self, closing: impl IntoReactive<bool>) -> Self {
        self.bind_prop(closing, |v: bool| Prop::Modal(ModalProp::Closing(v)))
    }

    /// Opening it gives the keyboard focus to its first control (default
    /// true; desktops and the web, TS: `autoFocus`). With `false` no
    /// control in it has the focus until Tab moves it in, so a Return or
    /// Space the user was pressing confirms nothing; Tab still goes round
    /// inside it, and closing gives the focus back as before.
    pub fn auto_focus(self, focus: impl IntoReactive<bool>) -> Self {
        self.bind_prop(focus, |v: bool| Prop::Modal(ModalProp::AutoFocus(v)))
    }

    /// The heights an iOS sheet ([`ModalPresentation::PageSheet`] /
    /// [`ModalPresentation::FormSheet`]) rests at (none by default: the
    /// system's full height): the user drags it between them, the system
    /// way, and past the smallest it closes when [`Self::close_on_swipe`]
    /// allows. Ignored on other platforms and presentations, where
    /// `nsh_base::sheet` rests at detents.
    pub fn detents(self, detents: impl IntoReactive<Vec<SheetDetent>>) -> Self {
        self.bind_prop(detents, |v: Vec<SheetDetent>| {
            Prop::Modal(ModalProp::Detents(v))
        })
    }

    /// The detent of [`Self::detents`] the sheet rests at: it moves there
    /// when the value changes. The user's moves stand even when the app
    /// does not follow them; follow [`Self::on_detent_change`] to keep the
    /// value in step.
    pub fn detent(self, detent: impl IntoReactive<Option<SheetDetent>>) -> Self {
        self.bind_prop(detent, |v: Option<SheetDetent>| {
            Prop::Modal(ModalProp::Detent(v))
        })
    }

    /// The detent it opens at without [`Self::detent`] (default the
    /// smallest).
    pub fn default_detent(self, detent: impl IntoReactive<Option<SheetDetent>>) -> Self {
        self.bind_prop(detent, |v: Option<SheetDetent>| {
            Prop::Modal(ModalProp::DefaultDetent(v))
        })
    }

    /// The sheet shows the system's grabber at its top (default false).
    pub fn grabber(self, grabber: impl IntoReactive<bool>) -> Self {
        self.bind_prop(grabber, |v: bool| Prop::Modal(ModalProp::Grabber(v)))
    }

    /// Up to this detent of [`Self::detents`], what is behind the sheet is
    /// not dimmed and takes touches (default: dimmed at every detent).
    pub fn largest_undimmed_detent(self, detent: impl IntoReactive<Option<SheetDetent>>) -> Self {
        self.bind_prop(detent, |v: Option<SheetDetent>| {
            Prop::Modal(ModalProp::LargestUndimmedDetent(v))
        })
    }

    /// The user moved the sheet to another of its [`Self::detents`]
    /// (dragging it, its grabber, a scroll at its edge, a screen reader).
    pub fn on_detent_change<M>(self, listener: impl IntoListener<SheetDetent, M>) -> Self {
        self.listen(
            EventKind::DetentChange,
            listener.into_listener(),
            events::sheet_detent,
        )
    }

    /// The user tried to close it (Escape or back, a backdrop press, a
    /// swipe down), whether or not it closed: leave it out of the view
    /// (its region) to close it.
    pub fn on_cancel<M>(self, listener: impl IntoListener<(), M>) -> Self {
        self.listen(
            EventKind::RequestClose,
            listener.into_listener(),
            events::unit,
        )
    }

    /// It finished appearing.
    pub fn on_open<M>(self, listener: impl IntoListener<(), M>) -> Self {
        self.listen(EventKind::Show, listener.into_listener(), events::unit)
    }

    /// The user or the system closed it.
    pub fn on_close<M>(self, listener: impl IntoListener<(), M>) -> Self {
        self.listen(EventKind::Dismiss, listener.into_listener(), events::unit)
    }
}

/// An orientation of the screen ([`Dialog::supported_orientations`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientation {
    /// Upright.
    Portrait,
    /// Upside down.
    PortraitUpsideDown,
    /// Either landscape.
    Landscape,
    /// Landscape with the device turned clockwise from upright, its home
    /// side on the left: UIKit's `landscapeLeft`, Android's reverse
    /// landscape.
    LandscapeLeft,
    /// Landscape with the device turned counterclockwise from upright, its
    /// home side on the right: UIKit's `landscapeRight`, Android's
    /// landscape.
    LandscapeRight,
}

impl Orientation {
    fn bits(self) -> u8 {
        use crate::ModalConfig as M;
        match self {
            Orientation::Portrait => M::PORTRAIT,
            Orientation::PortraitUpsideDown => M::PORTRAIT_UPSIDE_DOWN,
            Orientation::Landscape => M::LANDSCAPE_LEFT | M::LANDSCAPE_RIGHT,
            Orientation::LandscapeLeft => M::LANDSCAPE_LEFT,
            Orientation::LandscapeRight => M::LANDSCAPE_RIGHT,
        }
    }
}

impl WebView {
    /// Loads `html` (relative links against `base_url`) instead of a URL;
    /// a bound page loads again when it changes.
    pub fn html(self, html: impl IntoReactive<String>, base_url: Option<&str>) -> Self {
        let base_url: Option<Arc<str>> = base_url.map(Into::into);
        self.bind_prop(html, move |html: String| {
            Prop::Native(NativeProp::Source(WebSource::Html {
                html: html.into(),
                base_url: base_url.clone(),
            }))
        })
    }

    /// Runs after each page loads.
    pub fn injected_java_script(self, script: impl IntoReactive<String>) -> Self {
        self.bind_prop(script, |script: String| {
            Prop::Native(NativeProp::InjectedJavaScript(Some(script.into())))
        })
    }

    /// One more origin the web view may show and navigate to besides
    /// `webview.hosts`, known only while the app runs
    /// (`scheme://host[:port]`, matched exactly): needs
    /// `"runtimeOrigin": true` in `capabilities.webview`
    /// ([`crate::access::WebOrigin`]). Set with the source, it applies to
    /// it; changed later, from the next navigation.
    pub fn allow_origin(self, origin: impl IntoReactive<String>) -> Self {
        self.bind_prop(origin, |origin: String| {
            Prop::Native(NativeProp::AllowOrigin(Some(origin.into())))
        })
    }

    /// The hosts the web view may show and navigate to, narrower than
    /// `webview.hosts`: the same host patterns (`*`, `*.example.com`, a host
    /// name); an empty list refuses every web page
    /// ([`crate::access::WebHosts`]). The platform refuses any other `http`
    /// or `https` page before its request is made and reports `on_error`
    /// with `ERR_ACCESS_DENIED`. It never widens the app's grant.
    pub fn allow_navigation<S: Into<Arc<str>>>(self, hosts: impl IntoIterator<Item = S>) -> Self {
        let hosts = hosts.into_iter().map(Into::into).collect();
        self.set(Prop::Native(NativeProp::AllowNavigation(Some(hosts))))
    }

    /// Runs before each page's own scripts.
    pub fn injected_java_script_before_content(self, script: impl IntoReactive<String>) -> Self {
        self.bind_prop(script, |script: String| {
            Prop::Native(NativeProp::InjectedJavaScriptBefore(Some(script.into())))
        })
    }

    /// The user agent it sends.
    pub fn user_agent(self, agent: impl IntoReactive<String>) -> Self {
        self.bind_prop(agent, |agent: String| {
            Prop::Native(NativeProp::UserAgent(Some(agent.into())))
        })
    }

    /// Scrolls (default yes).
    pub fn scrollable(self, enabled: impl IntoReactive<bool>) -> Self {
        self.bind_prop(enabled, |enabled: bool| {
            Prop::Native(NativeProp::Scrollable(enabled))
        })
    }

    /// Runs the pages' JavaScript (default yes).
    pub fn java_script_enabled(self, enabled: impl IntoReactive<bool>) -> Self {
        self.bind_prop(enabled, |enabled: bool| {
            Prop::Native(NativeProp::JavaScriptEnabled(enabled))
        })
    }

    /// Swipes go back and forward (iOS).
    pub fn back_forward_gestures(self, enabled: impl IntoReactive<bool>) -> Self {
        self.bind_prop(enabled, |enabled: bool| {
            Prop::Native(NativeProp::BackForwardGestures(enabled))
        })
    }

    /// Keeps the page's website data (cookies, storage, the cache) only
    /// as long as the web view, apart from the app's other web views
    /// (default no; Android: no HTTP cache and no saved form data). Read
    /// when the web view is made, so it takes a value, not a signal.
    pub fn incognito(self, incognito: bool) -> Self {
        self.set(Prop::Native(NativeProp::Incognito(incognito)))
    }

    /// Lets the person pinch to zoom the page, also past its viewport's
    /// scale limits (default no: each platform's own behavior, see the
    /// `zoomable` prop). Read when the web view is made, as
    /// [`incognito`](Self::incognito).
    pub fn zoomable(self, zoomable: bool) -> Self {
        self.set(Prop::Native(NativeProp::Zoomable(zoomable)))
    }

    /// Serves the page the URLs of `scheme` (`"app-image"` for
    /// `<img src="app-image://img/1">`, the form every platform passes on as
    /// written) from the app: `handler` answers each
    /// request with bytes and a MIME type
    /// ([`WebResourceRequest::respond`](crate::web_resource::WebResourceRequest::respond)),
    /// now or later and from any thread, and the web engine loads them as
    /// it loads any subresource, with no `data:` URL or script in between
    /// (iOS and macOS, Linux, Windows). A page of the scheme that the app
    /// itself shows (`web_view("app-assets://app/")`, or as a base URL)
    /// needs no `webview.hosts` entry. The platform calls `handler` on its main
    /// thread, so it returns at once and leaves slow work to a thread of
    /// its own. Several schemes are several calls; one called again
    /// replaces its handler. `scheme` is a letter followed by letters,
    /// digits, `+`, `-` or `.`, none of the web's or the system's (`http`,
    /// `file`, `data`, ...): another is ignored with a warning. Read when
    /// the web view is made, as [`incognito`](Self::incognito)
    /// ([`crate::web_resource`]).
    pub fn url_scheme(
        self,
        scheme: &str,
        handler: impl Fn(crate::web_resource::WebResourceRequest) + Send + Sync + 'static,
    ) -> Self {
        let scheme = match crate::web_resource::WebUrlScheme::new(scheme, handler) {
            Ok(scheme) => scheme,
            Err(e) => {
                log::warn!(target: "js", "web view: {e}");
                return self;
            }
        };
        let mut schemes = self
            .0
            .attrs
            .props
            .iter()
            .find_map(|p| match p {
                Prop::Native(NativeProp::UrlSchemes(list)) => Some(list.clone()),
                _ => None,
            })
            .unwrap_or_default();
        schemes.retain(|s| s.scheme() != scheme.scheme());
        schemes.push(scheme);
        self.set(Prop::Native(NativeProp::UrlSchemes(schemes)))
    }

    /// A page started loading.
    pub fn on_load_start<M>(self, listener: impl IntoListener<WebNavigation, M>) -> Self {
        self.listen(
            EventKind::LoadStart,
            listener.into_listener(),
            events::navigation,
        )
    }

    /// A page loaded.
    pub fn on_load<M>(self, listener: impl IntoListener<WebNavigation, M>) -> Self {
        self.listen(
            EventKind::Load,
            listener.into_listener(),
            events::navigation,
        )
    }

    /// A page failed to load (the message).
    pub fn on_error<M>(self, listener: impl IntoListener<str, M>) -> Self {
        self.listen(EventKind::Error, listener.into_listener(), events::message)
    }

    /// The platform shows no web view here: it has no web engine, or its
    /// engine failed to start (the message; TS: `onError` with `code`
    /// `"ERR_FEATURE_UNAVAILABLE_ON_PLATFORM"`). [`on_error`](Self::on_error)
    /// hears it too. [`web_view_available`](crate::element::web_view_available)
    /// asks ahead.
    pub fn on_unavailable<M>(self, listener: impl IntoListener<str, M>) -> Self {
        self.listen(
            EventKind::Error,
            listener.into_listener(),
            events::unavailable,
        )
    }

    /// The page's web content process ended: it crashed, or the system
    /// reclaimed its memory (the message; TS: `onError` with `code`
    /// `"ERR_NSH_WEBVIEW_TERMINATED"`). The app keeps running and the web
    /// view shows no page until [`reload`](crate::element::ElementRef::reload),
    /// [`load`](crate::element::ElementRef::load) or a new source. [`on_error`](Self::on_error) hears it too.
    pub fn on_process_terminated<M>(self, listener: impl IntoListener<str, M>) -> Self {
        self.listen(
            EventKind::Error,
            listener.into_listener(),
            events::terminated,
        )
    }

    /// The page called `window.nsh.postMessage(data)`.
    pub fn on_message<M>(self, listener: impl IntoListener<str, M>) -> Self {
        self.listen(EventKind::Message, listener.into_listener(), events::data)
    }

    /// It navigated.
    pub fn on_navigation_state_change<M>(
        self,
        listener: impl IntoListener<WebNavigation, M>,
    ) -> Self {
        self.listen(
            EventKind::NavigationStateChange,
            listener.into_listener(),
            events::navigation,
        )
    }

    /// A download started, finished, failed or was cancelled (the core's
    /// `onDownload` lifecycle). Registering it makes automatic
    /// downloads write into the app's data directory
    /// (`downloads/<id>/<filename>`), unless
    /// [`on_download_pending`](Self::on_download_pending) is also
    /// registered, which makes every destination the app's.
    pub fn on_download<M>(
        self,
        listener: impl IntoListener<crate::webview::WebDownload, M>,
    ) -> Self {
        self.listen(
            EventKind::Download,
            listener.into_listener(),
            events::web_download,
        )
        .set(Prop::Native(NativeProp::DeferDownloads(true)))
    }

    /// The page asked to download a file and waits for the app's
    /// destination. Registering this listener is what asks for that: the
    /// platform holds the transfer and writes nothing until the app answers
    /// ([`accept`](crate::webview::WebDownloadPending::accept) or
    /// [`cancel`](crate::webview::WebDownloadPending::cancel)), and a
    /// download the app never answers is cancelled after a bounded wait.
    /// Without this listener the platform keeps its automatic behavior.
    pub fn on_download_pending<M>(
        self,
        listener: impl IntoListener<crate::webview::WebDownloadPending, M>,
    ) -> Self {
        self.listen(
            EventKind::DownloadPending,
            listener.into_listener(),
            events::web_download_pending,
        )
        .set(Prop::Native(NativeProp::DeferDownloads(true)))
    }
}

impl Video {
    /// An image (a URL or `asset:/` URI) shown while the video loads,
    /// until its first frame is ready.
    pub fn poster(self, url: impl IntoReactive<String>) -> Self {
        self.bind_prop(url, |url: String| {
            Prop::Native(NativeProp::Poster(Some(url.into())))
        })
    }

    /// Paused.
    pub fn paused(self, paused: impl IntoReactive<bool>) -> Self {
        self.bind_prop(paused, |paused: bool| {
            Prop::Native(NativeProp::Paused(paused))
        })
    }

    /// Without sound.
    pub fn muted(self, muted: impl IntoReactive<bool>) -> Self {
        self.bind_prop(muted, |muted: bool| Prop::Native(NativeProp::Muted(muted)))
    }

    /// 0..1.
    pub fn volume(self, volume: impl IntoReactive<f32>) -> Self {
        self.bind_prop(volume, |volume: f32| {
            Prop::Native(NativeProp::Volume(volume))
        })
    }

    /// Playback speed.
    pub fn rate(self, rate: impl IntoReactive<f32>) -> Self {
        self.bind_prop(rate, |rate: f32| Prop::Native(NativeProp::Rate(rate)))
    }

    /// Starts over at the end.
    pub fn repeat(self, repeat: impl IntoReactive<bool>) -> Self {
        self.bind_prop(repeat, |repeat: bool| {
            Prop::Native(NativeProp::Repeat(repeat))
        })
    }

    /// The platform's playback controls.
    pub fn controls(self, controls: impl IntoReactive<bool>) -> Self {
        self.bind_prop(controls, |controls: bool| {
            Prop::Native(NativeProp::Controls(controls))
        })
    }

    /// Milliseconds between [`Self::on_progress`] events (default 250).
    pub fn progress_interval(self, ms: impl IntoReactive<f32>) -> Self {
        self.bind_prop(ms, |ms: f32| Prop::Native(NativeProp::ProgressInterval(ms)))
    }

    /// What its sound does to the rest of the device's audio while it
    /// plays (default: the app's audio settings).
    pub fn audio_session(self, session: impl IntoReactive<AudioSession>) -> Self {
        self.bind_prop(session, |session: AudioSession| {
            Prop::Native(NativeProp::AudioSession(session))
        })
    }

    /// It started loading.
    pub fn on_load_start<M>(self, listener: impl IntoListener<(), M>) -> Self {
        self.listen(EventKind::LoadStart, listener.into_listener(), events::unit)
    }

    /// It loaded: length and size.
    pub fn on_load<M>(self, listener: impl IntoListener<VideoInfo, M>) -> Self {
        self.listen(EventKind::Load, listener.into_listener(), events::video)
    }

    /// It played on.
    pub fn on_progress<M>(self, listener: impl IntoListener<VideoProgress, M>) -> Self {
        self.listen(
            EventKind::Progress,
            listener.into_listener(),
            events::progress,
        )
    }

    /// It played to its end.
    pub fn on_end<M>(self, listener: impl IntoListener<(), M>) -> Self {
        self.listen(EventKind::End, listener.into_listener(), events::unit)
    }

    /// It started (`true`) or stopped buffering.
    pub fn on_buffer<M>(self, listener: impl IntoListener<bool, M>) -> Self {
        self.listen(
            EventKind::Buffer,
            listener.into_listener(),
            events::buffering,
        )
    }

    /// It failed (the message).
    pub fn on_error<M>(self, listener: impl IntoListener<str, M>) -> Self {
        self.listen(EventKind::Error, listener.into_listener(), events::message)
    }
}

impl NativeView {
    /// Its prop `name` (any JSON value), as JS's `nativeComponent` passes it;
    /// a bound one is passed again when it changes.
    pub fn prop(self, name: &str, value: impl IntoReactive<JsonValue>) -> Self {
        let name: Arc<str> = name.into();
        self.bind_prop(value, move |value| {
            Prop::ComponentProp(name.clone(), Some(value))
        })
    }

    /// Binds its prop `name` to an animated value: the platform hands the
    /// value (a number or a color) to the component on every frame it
    /// changes, with no engine work per frame (JS: an animated value given
    /// to a `nativeComponent` prop). A value set with [`Self::prop`] under
    /// that name waits until the binding goes.
    pub fn bind_animated_prop(mut self, name: &str, value: &impl super::Animated) -> Self {
        if let Some(node) = value.animated_node().live() {
            set(
                &mut self.0,
                Prop::ComponentPropBinding(name.into(), Some(node.id())),
            );
            self.0.attrs.rare_mut().bound.push(node);
        }
        self
    }

    /// It emitted an event.
    pub fn on_native_event<M>(self, listener: impl IntoListener<NativeEvent, M>) -> Self {
        self.listen(
            EventKind::NativeEvent,
            listener.into_listener(),
            events::native,
        )
    }
}

impl GpuView {
    /// Its renderer (`nsh-gpu` makes the source: `GpuViewExt::renderer`).
    pub fn source(self, source: crate::gpu::GpuSource) -> Self {
        self.set(Prop::GpuRenderer(Some(source)))
    }

    /// The renderer a UI set registered as `name`
    /// ([`super::Registry::gpu_renderer_source`]), as TSX's `gpuView(name)`
    /// names it.
    pub fn renderer_named(self, name: &str) -> Self {
        self.set(Prop::Component(name.into()))
    }

    /// Its renderer's prop `name` (any JSON value), handed to the renderer
    /// before its next frame; a bound one is handed again when it changes.
    pub fn prop(self, name: &str, value: impl IntoReactive<JsonValue>) -> Self {
        let name: Arc<str> = name.into();
        self.bind_prop(value, move |value| {
            Prop::ComponentProp(name.clone(), Some(value))
        })
    }

    /// Binds its renderer's prop `name` to an animated value: the platform
    /// hands the renderer the value (a number or a color) on every frame it
    /// changes, with no engine work per frame. A value set with
    /// [`Self::prop`] under that name waits until the binding goes.
    pub fn bind_animated_prop(mut self, name: &str, value: &impl super::Animated) -> Self {
        if let Some(node) = value.animated_node().live() {
            set(
                &mut self.0,
                Prop::ComponentPropBinding(name.into(), Some(node.id())),
            );
            self.0.attrs.rare_mut().bound.push(node);
        }
        self
    }

    /// Its renderer emitted an event.
    pub fn on_native_event<M>(self, listener: impl IntoListener<NativeEvent, M>) -> Self {
        self.listen(
            EventKind::NativeEvent,
            listener.into_listener(),
            events::native,
        )
    }
}

/// A number in a drawing: a constant, or an animated value the canvas reads
/// while it draws (it draws again natively as the value moves).
#[derive(Debug, Clone, PartialEq)]
pub struct CanvasArg(pub(crate) CanvasArgKind);

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CanvasArgKind {
    Const(f32),
    Node(super::LiveNode),
}

impl From<f32> for CanvasArg {
    fn from(n: f32) -> Self {
        Self(CanvasArgKind::Const(n))
    }
}

/// A length (coordinates, sizes, line widths, radii).
impl From<Points> for CanvasArg {
    fn from(n: Points) -> Self {
        Self(CanvasArgKind::Const(n.0))
    }
}

impl From<Point<Points>> for Point<CanvasArg> {
    fn from(point: Point<Points>) -> Self {
        point.map(Into::into)
    }
}

/// An angle (arcs, rotations).
impl From<Radians> for CanvasArg {
    fn from(n: Radians) -> Self {
        Self(CanvasArgKind::Const(n.0))
    }
}

/// An animated value whose owner is gone counts as 0.
impl<A: super::Animated> From<&A> for CanvasArg {
    fn from(a: &A) -> Self {
        Self(match a.animated_node().live() {
            Some(node) => CanvasArgKind::Node(node),
            None => CanvasArgKind::Const(0.0),
        })
    }
}

/// What a drawing fills or strokes with (`fillStyle` / `strokeStyle`): a
/// color, a gradient ([`CanvasGradient::linear`], `radial`, `conic`), or a
/// animated value interpolating colors
/// ([`super::AnimatedNode::interpolate_colors`]), read as it moves.
#[derive(Debug, Clone, PartialEq)]
pub struct CanvasPaint(CanvasPaintKind);

#[derive(Debug, Clone, PartialEq)]
enum CanvasPaintKind {
    Color(Color),
    Gradient(Arc<CanvasGradient>),
    Node(super::LiveNode),
}

impl From<Color> for CanvasPaint {
    fn from(color: Color) -> Self {
        Self(CanvasPaintKind::Color(color))
    }
}

impl From<Hsla> for CanvasPaint {
    fn from(color: Hsla) -> Self {
        Color::from(color).into()
    }
}

impl From<Rgba> for CanvasPaint {
    fn from(color: Rgba) -> Self {
        Color::from(color).into()
    }
}

impl From<CanvasGradient> for CanvasPaint {
    fn from(gradient: CanvasGradient) -> Self {
        Self(CanvasPaintKind::Gradient(Arc::new(gradient)))
    }
}

impl From<Arc<CanvasGradient>> for CanvasPaint {
    fn from(gradient: Arc<CanvasGradient>) -> Self {
        Self(CanvasPaintKind::Gradient(gradient))
    }
}

/// An animated value whose owner is gone paints nothing (transparent).
impl<A: super::Animated> From<&A> for CanvasPaint {
    fn from(a: &A) -> Self {
        Self(match a.animated_node().live() {
            Some(node) => CanvasPaintKind::Node(node),
            None => CanvasPaintKind::Color(Color::TRANSPARENT),
        })
    }
}

/// Records a [`Drawing`] with the HTML Canvas 2D operations (Rust names):
/// `Painter::new().fill_color(red).fill_rect(px(0.0), px(0.0), w, h).finish()`.
/// Coordinates are points from the canvas's top left. Numbers and paints
/// may be animated values (the canvas draws again natively as they move);
/// operations without a method here are built by hand with
/// [`Painter::num`], [`Painter::paint`] and [`Painter::op`]. Text is
/// measured with [`super::measure_text`].
#[derive(Debug, Clone, Default)]
pub struct Painter {
    drawing: Drawing,
    /// Finds the slots of the animated values it reads.
    slots: crate::canvas::SlotIndex,
    /// The nodes of the animated values the drawing reads, held with it
    /// (one per slot).
    nodes: Vec<super::LiveNode>,
    /// Of the slots of the drawing it started from ([`From<Drawing>`]),
    /// which ones' nodes it holds: it holds each once it reads it.
    inherited: Vec<bool>,
}

impl Painter {
    /// An empty drawing.
    pub fn new() -> Self {
        Self::default()
    }

    /// The drawing.
    pub fn finish(self) -> Drawing {
        self.drawing
    }

    /// Renders the drawing offscreen into an image of `size` points, as a
    /// canvas of that size draws it on screen (TS: `OffscreenCanvas`'s
    /// `convertToBlob`), with `options`' scale (default: the screen's) and
    /// format (default: PNG). To await in a task: the encoded bytes, or why
    /// not: `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` where the platform renders
    /// none (`nsh test`'s headless runs among them), a `RangeError` for a
    /// size or scale that is not a positive number, `ERR_NSH_QUOTA_EXCEEDED`
    /// for an image over 16384 pixels a side or 64 megapixels or past 16
    /// renders at once, `ETIMEDOUT` when the platform has not answered in
    /// 30 seconds.
    pub fn render(
        self,
        size: Size<Points>,
        options: crate::canvas::render::RenderOptions,
    ) -> crate::element::Answer<Result<Vec<u8>, crate::element::JsError>> {
        crate::element::ambient::render_canvas(crate::canvas::render::RenderRequest {
            drawing: self.drawing,
            size,
            scale: options.scale,
            format: options.format,
        })
    }

    /// `value` as a number of this drawing, for an operation built by hand
    /// ([`Self::op`]): an animated value becomes a slot the canvas reads while
    /// it draws, kept alive with the drawing. A drawing reads up to 65 536
    /// animated values; the ones past that are 0, as a value whose owner is
    /// gone.
    pub fn num(&mut self, value: impl Into<CanvasArg>) -> Num {
        match value.into().0 {
            CanvasArgKind::Const(n) => Num::Const(n),
            CanvasArgKind::Node(node) => self.slot(node).map_or(Num::Const(0.0), Num::Slot),
        }
    }

    /// `paint` as a paint of this drawing, for an operation built by hand
    /// ([`Self::op`]). An animated value past the 65 536 a drawing reads is
    /// transparent, as one whose owner is gone.
    pub fn paint(&mut self, paint: impl Into<CanvasPaint>) -> Paint {
        match paint.into().0 {
            CanvasPaintKind::Color(color) => Paint::Color(color),
            CanvasPaintKind::Gradient(gradient) => Paint::Gradient(gradient),
            CanvasPaintKind::Node(node) => self
                .slot(node)
                .map_or(Paint::Color(Color::TRANSPARENT), Paint::Slot),
        }
    }

    fn slot(&mut self, node: super::LiveNode) -> Option<u16> {
        let slots = self.drawing.slots.len();
        let slot = self.slots.slot(&mut self.drawing.slots, node.id())?;
        // A value read again is held already (its slot's node is this
        // one), except the first time for a slot of the drawing it started
        // from.
        let held = match self.inherited.get_mut(slot as usize) {
            Some(held) => std::mem::replace(held, true),
            None => (slot as usize) < slots,
        };
        if !held {
            self.nodes.push(node);
        }
        Some(slot)
    }

    /// Adds `node`: a part of the drawing that assistive technologies and
    /// UI tests see as an element of its own ([`crate::canvas::CanvasNode`]).
    pub fn node(mut self, node: crate::canvas::CanvasNode) -> Self {
        self.drawing.nodes.push(node);
        self
    }

    /// Records `op` (one built by hand: its numbers and paints from
    /// [`Self::num`] and [`Self::paint`]).
    pub fn op(mut self, op: CanvasOp) -> Self {
        self.drawing.ops.push(op);
        self
    }

    fn path(self, op: PathOp) -> Self {
        self.op(CanvasOp::Path(op))
    }

    /// Whether `point` (in the canvas, as a touch's location) is inside the
    /// current path by `rule`, with the transform, as recorded so far (TS:
    /// `cx.isPointInPath(x, y, rule)`). Answered from the geometry here,
    /// with no platform round trip; a number given as an animated value
    /// counts as 0, as in TS. To find what is under a tap, build the
    /// canvas's painter in a function the press handler calls too.
    pub fn is_point_in_path(&self, point: Point<Points>, rule: FillRule) -> bool {
        crate::canvas::point_in_path(&self.drawing.ops, None, rule, point, |_| 0.0)
    }

    /// Whether `point` is on the stroke of the current path with the line
    /// width and cap recorded so far (TS: `cx.isPointInStroke(x, y)`;
    /// round joins, no dashes). See [`Self::is_point_in_path`].
    pub fn is_point_in_stroke(&self, point: Point<Points>) -> bool {
        crate::canvas::point_in_stroke(&self.drawing.ops, None, point, |_| 0.0)
    }

    /// Whether `point` is inside `path` by `rule`, with the transform
    /// recorded so far (TS: `cx.isPointInPath(path2d, x, y, rule)`): the
    /// shape [`Self::fill_path`] drew under a tap. See
    /// [`Self::is_point_in_path`].
    pub fn path_contains(&self, path: &Path, point: Point<Points>, rule: FillRule) -> bool {
        crate::canvas::point_in_path(&self.drawing.ops, Some(path), rule, point, |_| 0.0)
    }

    /// Whether `point` is on the stroke of `path` with the transform, line
    /// width and cap recorded so far (TS: `cx.isPointInStroke(path2d, x,
    /// y)`). See [`Self::is_point_in_path`].
    pub fn stroke_contains(&self, path: &Path, point: Point<Points>) -> bool {
        crate::canvas::point_in_stroke(&self.drawing.ops, Some(path), point, |_| 0.0)
    }

    /// Saves the state (styles, transform, clip).
    pub fn save(self) -> Self {
        self.op(CanvasOp::Save)
    }

    /// Restores the state saved last.
    pub fn restore(self) -> Self {
        self.op(CanvasOp::Restore)
    }

    /// Moves the origin.
    pub fn translate(mut self, x: impl Into<CanvasArg>, y: impl Into<CanvasArg>) -> Self {
        let (x, y) = (self.num(x), self.num(y));
        self.op(CanvasOp::Translate(x, y))
    }

    /// Scales the axes.
    pub fn scale(mut self, x: impl Into<CanvasArg>, y: impl Into<CanvasArg>) -> Self {
        let (x, y) = (self.num(x), self.num(y));
        self.op(CanvasOp::Scale(x, y))
    }

    /// Rotates the axes, clockwise (a [`Radians`], or an animated value of
    /// radians).
    pub fn rotate(mut self, angle: impl Into<CanvasArg>) -> Self {
        let a = self.num(angle);
        self.op(CanvasOp::Rotate(a))
    }

    /// Multiplies the transform by the matrix `[a c e; b d f]`
    /// (`transform`).
    pub fn transform(mut self, m: [impl Into<CanvasArg>; 6]) -> Self {
        let m = m.map(|n| self.num(n));
        self.op(CanvasOp::Transform(m))
    }

    /// Replaces the transform with the matrix `[a c e; b d f]`
    /// (`setTransform`).
    pub fn set_transform(mut self, m: [impl Into<CanvasArg>; 6]) -> Self {
        let m = m.map(|n| self.num(n));
        self.op(CanvasOp::SetTransform(m))
    }

    /// Back to no transform (`resetTransform`).
    pub fn reset_transform(self) -> Self {
        self.set_transform([1.0, 0.0, 0.0, 1.0, 0.0, 0.0])
    }

    /// Starts a new path.
    pub fn begin_path(self) -> Self {
        self.op(CanvasOp::BeginPath)
    }

    /// Starts a subpath at (`x`, `y`).
    pub fn move_to(mut self, x: impl Into<CanvasArg>, y: impl Into<CanvasArg>) -> Self {
        let (x, y) = (self.num(x), self.num(y));
        self.path(PathOp::MoveTo(x, y))
    }

    /// A straight line to (`x`, `y`).
    pub fn line_to(mut self, x: impl Into<CanvasArg>, y: impl Into<CanvasArg>) -> Self {
        let (x, y) = (self.num(x), self.num(y));
        self.path(PathOp::LineTo(x, y))
    }

    /// A quadratic Bézier curve to `to` (`quadraticCurveTo`).
    /// Each coordinate can be a constant or an animated value.
    pub fn quadratic_curve_to(
        mut self,
        control: impl Into<Point<CanvasArg>>,
        to: impl Into<Point<CanvasArg>>,
    ) -> Self {
        let (control, to) = (control.into(), to.into());
        let coords = [control.x, control.y, to.x, to.y].map(|v| self.num(v));
        self.path(PathOp::QuadTo(coords))
    }

    /// A cubic Bézier curve to `to` (`bezierCurveTo`).
    /// Each coordinate can be a constant or an animated value.
    pub fn bezier_curve_to(
        mut self,
        c1: impl Into<Point<CanvasArg>>,
        c2: impl Into<Point<CanvasArg>>,
        to: impl Into<Point<CanvasArg>>,
    ) -> Self {
        let (c1, c2, to) = (c1.into(), c2.into(), to.into());
        let coords = [c1.x, c1.y, c2.x, c2.y, to.x, to.y].map(|v| self.num(v));
        self.path(PathOp::CubicTo(coords))
    }

    /// A circular arc around (`x`, `y`); angles clockwise from the x axis
    /// ([`Radians`], or animated values of radians).
    pub fn arc(
        self,
        x: impl Into<CanvasArg>,
        y: impl Into<CanvasArg>,
        radius: impl Into<CanvasArg>,
        start: impl Into<CanvasArg>,
        end: impl Into<CanvasArg>,
    ) -> Self {
        self.arc_in(x, y, radius, start, end, false)
    }

    /// [`Self::arc`] drawn counterclockwise.
    pub fn arc_counterclockwise(
        self,
        x: impl Into<CanvasArg>,
        y: impl Into<CanvasArg>,
        radius: impl Into<CanvasArg>,
        start: impl Into<CanvasArg>,
        end: impl Into<CanvasArg>,
    ) -> Self {
        self.arc_in(x, y, radius, start, end, true)
    }

    fn arc_in(
        mut self,
        x: impl Into<CanvasArg>,
        y: impl Into<CanvasArg>,
        radius: impl Into<CanvasArg>,
        start: impl Into<CanvasArg>,
        end: impl Into<CanvasArg>,
        ccw: bool,
    ) -> Self {
        let (x, y, radius, start, end) = (
            self.num(x),
            self.num(y),
            self.num(radius),
            self.num(start),
            self.num(end),
        );
        self.path(PathOp::Arc {
            x,
            y,
            radius,
            start,
            end,
            ccw,
        })
    }

    /// An arc of `radius` tangent to the lines to `p1` and on to `p2`
    /// (`arcTo`): a rounded corner.
    pub fn arc_to(self, p1: Point<Points>, p2: Point<Points>, radius: Points) -> Self {
        let c = |v: Points| Num::Const(v.0);
        self.path(PathOp::ArcTo([
            c(p1.x),
            c(p1.y),
            c(p2.x),
            c(p2.y),
            c(radius),
        ]))
    }

    /// An elliptical arc around `center` with radii `radii` turned by
    /// `rotation`; angles clockwise (`counterclockwise` draws the other
    /// way).
    pub fn ellipse(
        self,
        center: Point<Points>,
        radii: Size<Points>,
        rotation: Radians,
        start: Radians,
        end: Radians,
        counterclockwise: bool,
    ) -> Self {
        let c = Num::Const;
        self.path(PathOp::Ellipse {
            geometry: [
                c(center.x.0),
                c(center.y.0),
                c(radii.width.0),
                c(radii.height.0),
                c(rotation.0),
            ],
            start: c(start.0),
            end: c(end.0),
            ccw: counterclockwise,
        })
    }

    /// A rectangle subpath.
    pub fn rect(self, rect: Bounds<Points>) -> Self {
        self.path(PathOp::Rect(nums(rect)))
    }

    /// A rectangle subpath with round corners (one radius for all).
    pub fn round_rect(self, rect: Bounds<Points>, radius: Points) -> Self {
        self.round_rect_corners(rect, Corners::all(radius))
    }

    /// A rectangle subpath with round corners.
    pub fn round_rect_corners(self, rect: Bounds<Points>, radii: Corners<Points>) -> Self {
        let c = |v: Points| Num::Const(v.0);
        self.path(PathOp::RoundRect(
            nums(rect),
            [
                c(radii.top_left),
                c(radii.top_right),
                c(radii.bottom_right),
                c(radii.bottom_left),
            ],
        ))
    }

    /// A straight line back to the subpath's start.
    pub fn close_path(self) -> Self {
        self.path(PathOp::Close)
    }

    /// Fills the current path.
    pub fn fill(self) -> Self {
        self.fill_with(FillRule::NonZero)
    }

    /// Fills the current path by `rule`.
    pub fn fill_with(self, rule: FillRule) -> Self {
        self.op(CanvasOp::Fill(None, rule))
    }

    /// Fills `path` (TS: `fill(path2d)`; parse SVG data once with
    /// [`crate::canvas::svg_path`]).
    pub fn fill_path(self, path: &Path, rule: FillRule) -> Self {
        self.op(CanvasOp::Fill(Some(path.clone()), rule))
    }

    /// Fills SVG path data (parsed now: [`Self::fill_path`] reuses a
    /// parsed path).
    pub fn fill_svg(self, data: &str) -> Self {
        self.fill_path(&crate::canvas::svg_path(data), FillRule::NonZero)
    }

    /// Strokes the current path.
    pub fn stroke(self) -> Self {
        self.op(CanvasOp::Stroke(None))
    }

    /// Strokes `path` (TS: `stroke(path2d)`).
    pub fn stroke_path(self, path: &Path) -> Self {
        self.op(CanvasOp::Stroke(Some(path.clone())))
    }

    /// Strokes SVG path data (parsed now).
    pub fn stroke_svg(self, data: &str) -> Self {
        self.stroke_path(&crate::canvas::svg_path(data))
    }

    /// Clips to the current path.
    pub fn clip(self) -> Self {
        self.clip_with(FillRule::NonZero)
    }

    /// Clips to the current path by `rule`.
    pub fn clip_with(self, rule: FillRule) -> Self {
        self.op(CanvasOp::Clip(None, rule))
    }

    /// Clips to `path` (TS: `clip(path2d)`).
    pub fn clip_path(self, path: &Path, rule: FillRule) -> Self {
        self.op(CanvasOp::Clip(Some(path.clone()), rule))
    }

    /// Fills a rectangle (its numbers [`Points`], or animated values).
    pub fn fill_rect(
        mut self,
        x: impl Into<CanvasArg>,
        y: impl Into<CanvasArg>,
        w: impl Into<CanvasArg>,
        h: impl Into<CanvasArg>,
    ) -> Self {
        let (x, y, w, h) = (self.num(x), self.num(y), self.num(w), self.num(h));
        self.op(CanvasOp::FillRect([x, y, w, h]))
    }

    /// Strokes a rectangle.
    pub fn stroke_rect(self, rect: Bounds<Points>) -> Self {
        self.op(CanvasOp::StrokeRect(nums(rect)))
    }

    /// Makes a rectangle transparent.
    pub fn clear_rect(self, rect: Bounds<Points>) -> Self {
        self.op(CanvasOp::ClearRect(nums(rect)))
    }

    /// Fills with `color`.
    pub fn fill_color(self, color: impl Into<Hsla>) -> Self {
        self.fill_style(color.into())
    }

    /// Strokes with `color`.
    pub fn stroke_color(self, color: impl Into<Hsla>) -> Self {
        self.stroke_style(color.into())
    }

    /// Fills with `paint`: a color, a gradient or an animated value of colors
    /// (`fillStyle`).
    pub fn fill_style(mut self, paint: impl Into<CanvasPaint>) -> Self {
        let paint = self.paint(paint);
        self.op(CanvasOp::FillStyle(paint))
    }

    /// Fills with the canvas view's `fill` style (CSS's, inherited from the
    /// views around it; `currentColor` is its text color), or `initial`
    /// where nothing sets one: shapes a component draws take the app's
    /// `fill-*` classes, and follow them and the appearance without being
    /// drawn again ([`Drawing::view_paints`]).
    pub fn fill_style_from_view(self, initial: SvgPaint) -> Self {
        self.view_paint(
            ViewPaint::Fill(initial),
            CanvasOp::FillStyle(Paint::Color(Color::TRANSPARENT)),
        )
    }

    /// Strokes with the canvas view's `stroke` style, or `initial` where
    /// nothing sets one ([`Self::fill_style_from_view`]).
    pub fn stroke_style_from_view(self, initial: SvgPaint) -> Self {
        self.view_paint(
            ViewPaint::Stroke(initial),
            CanvasOp::StrokeStyle(Paint::Color(Color::TRANSPARENT)),
        )
    }

    /// Strokes as wide as the canvas view's `strokeWidth` style (1 where
    /// nothing sets one, CSS's initial value).
    pub fn line_width_from_view(self) -> Self {
        self.view_paint(ViewPaint::StrokeWidth, CanvasOp::LineWidth(Num::Const(1.0)))
    }

    /// Dashes strokes as the canvas view's `strokeDasharray` style does
    /// (solid where nothing sets one).
    pub fn line_dash_from_view(self) -> Self {
        self.view_paint(
            ViewPaint::StrokeDasharray,
            CanvasOp::LineDash(Arc::from([])),
        )
    }

    /// Fills the current path with the canvas view's background: its
    /// `backgroundColor` and its `backgroundImage` gradients (`bg-*`,
    /// `bg-linear-*` classes, the appearance's colors), positioned over
    /// `area` (this drawing's coordinates) as over a box of that size. The
    /// view then draws no background of its own: the background shows only
    /// where the path fills, as CSS's `clip-path` shows a box's
    /// ([`ViewPaint::Background`]). The canvas's state is kept around the
    /// fill.
    pub fn fill_background_from_view(self, area: Bounds<Points>) -> Self {
        self.view_paint(
            ViewPaint::Background {
                area,
                rule: FillRule::NonZero,
            },
            CanvasOp::Fill(None, FillRule::NonZero),
        )
    }

    /// Fits `view_box` into the canvas's laid-out box ([`ViewPaint::Fit`]),
    /// centered with its aspect ratio kept, and lays the canvas out at
    /// `view_box.size` where its style sets no size. Record it before the
    /// operations drawn in `view_box`'s coordinates.
    #[doc(hidden)]
    pub fn fit_view_box(self, view_box: Bounds<Points>) -> Self {
        self.view_paint(
            ViewPaint::Fit(crate::canvas::ViewBoxFit {
                view_box,
                align: Some((Percentage(0.5), Percentage(0.5))),
                slice: false,
                size: view_box.size,
            }),
            CanvasOp::Transform([1.0, 0.0, 0.0, 1.0, 0.0, 0.0].map(Num::Const)),
        )
    }

    fn view_paint(mut self, view: ViewPaint, placeholder: CanvasOp) -> Self {
        let at = self.drawing.ops.len() as u32;
        self.drawing.view_paints.push((at, view));
        self.op(placeholder)
    }

    /// Strokes with `paint` (`strokeStyle`).
    pub fn stroke_style(mut self, paint: impl Into<CanvasPaint>) -> Self {
        let paint = self.paint(paint);
        self.op(CanvasOp::StrokeStyle(paint))
    }

    /// The stroke width.
    pub fn line_width(mut self, width: impl Into<CanvasArg>) -> Self {
        let w = self.num(width);
        self.op(CanvasOp::LineWidth(w))
    }

    /// How strokes end.
    pub fn line_cap(self, cap: LineCap) -> Self {
        self.op(CanvasOp::LineCap(cap))
    }

    /// How stroke segments join.
    pub fn line_join(self, join: LineJoin) -> Self {
        self.op(CanvasOp::LineJoin(join))
    }

    /// How far mitered joins reach, in line widths (`miterLimit`; at least
    /// 1).
    pub fn miter_limit(self, limit: f32) -> Self {
        self.op(CanvasOp::MiterLimit(limit.max(1.0)))
    }

    /// Dashes: lengths of dashes and gaps.
    pub fn line_dash(self, segments: &[Points]) -> Self {
        self.op(CanvasOp::LineDash(segments.into()))
    }

    /// Where the dashes start along the line (`lineDashOffset`; an animated
    /// value marches them).
    pub fn line_dash_offset(mut self, offset: impl Into<CanvasArg>) -> Self {
        let o = self.num(offset);
        self.op(CanvasOp::LineDashOffset(o))
    }

    /// The opacity of what is drawn next.
    pub fn global_alpha(mut self, alpha: impl Into<CanvasArg>) -> Self {
        let a = self.num(alpha);
        self.op(CanvasOp::GlobalAlpha(a))
    }

    /// How what is drawn next combines with the canvas.
    pub fn composite(self, composite: Composite) -> Self {
        self.op(CanvasOp::Composite(composite))
    }

    /// Shadows of what is drawn next.
    pub fn shadow(self, color: impl Into<Hsla>, blur: Points, offset: Point<Points>) -> Self {
        self.op(CanvasOp::ShadowColor(Color::from(color.into())))
            .op(CanvasOp::ShadowBlur(blur.max(Points::ZERO)))
            .op(CanvasOp::ShadowOffset(offset))
    }

    /// The font (CSS `font` shorthand: `"600 14px Inter"`); an invalid one
    /// keeps the previous font, as in HTML.
    pub fn font(self, font: &str) -> Self {
        match CanvasFont::parse(font) {
            Some(font) => self.op(CanvasOp::Font(font)),
            None => self,
        }
    }

    /// The number forms of text (TS: `fontVariantNumeric`): with
    /// [`crate::style::FontVariant::TABULAR_NUMS`] figures have equal widths, so changing
    /// values do not jitter; `FontVariant::default()` keeps the font's.
    pub fn font_variant_numeric(self, numeric: crate::style::FontVariant) -> Self {
        self.op(CanvasOp::FontVariantNumeric(crate::style::FontVariant(
            numeric.0 & !crate::style::FontVariant::SMALL_CAPS,
        )))
    }

    /// Where text sits relative to its x.
    pub fn text_align(self, align: CanvasTextAlign) -> Self {
        self.op(CanvasOp::TextAlign(align))
    }

    /// Where text sits relative to its y.
    pub fn text_baseline(self, baseline: CanvasTextBaseline) -> Self {
        self.op(CanvasOp::TextBaseline(baseline))
    }

    /// Fills `text` at (`x`, `y`).
    pub fn fill_text(self, text: &str, x: impl Into<CanvasArg>, y: impl Into<CanvasArg>) -> Self {
        self.text(text, x, y, None, false)
    }

    /// Fills `text` at (`x`, `y`), narrowed to fit `max_width`.
    pub fn fill_text_max_width(
        self,
        text: &str,
        x: impl Into<CanvasArg>,
        y: impl Into<CanvasArg>,
        max_width: Points,
    ) -> Self {
        self.text(text, x, y, Some(max_width), false)
    }

    /// Strokes the outline of `text` at (`x`, `y`).
    pub fn stroke_text(self, text: &str, x: impl Into<CanvasArg>, y: impl Into<CanvasArg>) -> Self {
        self.text(text, x, y, None, true)
    }

    /// Strokes the outline of `text` at (`x`, `y`), narrowed to fit
    /// `max_width`.
    pub fn stroke_text_max_width(
        self,
        text: &str,
        x: impl Into<CanvasArg>,
        y: impl Into<CanvasArg>,
        max_width: Points,
    ) -> Self {
        self.text(text, x, y, Some(max_width), true)
    }

    fn text(
        mut self,
        text: &str,
        x: impl Into<CanvasArg>,
        y: impl Into<CanvasArg>,
        max_width: Option<Points>,
        stroke: bool,
    ) -> Self {
        let (text, x, y) = (text.into(), self.num(x), self.num(y));
        self.op(if stroke {
            CanvasOp::StrokeText {
                text,
                x,
                y,
                max_width,
            }
        } else {
            CanvasOp::FillText {
                text,
                x,
                y,
                max_width,
            }
        })
    }

    /// Draws the image at `uri` (a URL or `asset:/path`) into `dest`.
    pub fn draw_image(self, uri: &str, dest: Bounds<Points>) -> Self {
        self.draw_image_part(uri, None, dest)
    }

    /// Draws the part `source` of the image at `uri` (in the image's
    /// pixels; `None`: all of it) into `dest`.
    pub fn draw_image_part(
        self,
        uri: &str,
        source: Option<Bounds<ScaledPixels>>,
        dest: Bounds<Points>,
    ) -> Self {
        self.op(CanvasOp::DrawImage {
            image: CanvasImage { uri: uri.into() },
            source,
            dest: nums(dest),
        })
    }
}

/// `[x, y, w, h]` of `rect`, as a recorded rectangle's numbers.
fn nums(rect: Bounds<Points>) -> [Num; 4] {
    [
        rect.origin.x,
        rect.origin.y,
        rect.size.width,
        rect.size.height,
    ]
    .map(|v| Num::Const(v.0))
}

impl From<Drawing> for Painter {
    fn from(drawing: Drawing) -> Self {
        Self {
            inherited: vec![false; drawing.slots.len()],
            drawing,
            slots: Default::default(),
            nodes: Vec::new(),
        }
    }
}

crate::static_reactive!(ScreenAnimation: ScreenAnimation);
crate::static_reactive!(HeaderTitleAlign: HeaderTitleAlign);

/// A program where an optional one goes (`.transition_shader(wipe)`).
impl IntoReactive<Option<crate::shader::TransitionShader>> for crate::shader::TransitionShader {
    fn into_reactive(self) -> super::Reactive<Option<crate::shader::TransitionShader>> {
        super::Reactive::Static(Some(self))
    }
}

/// A backdrop where an optional one goes (`.macos_backdrop(backdrop)`).
impl IntoReactive<Option<crate::MacOsBackdrop>> for crate::MacOsBackdrop {
    fn into_reactive(self) -> super::Reactive<Option<crate::MacOsBackdrop>> {
        super::Reactive::Static(Some(self))
    }
}

/// A backdrop where an optional one goes (`.windows_backdrop(backdrop)`).
impl IntoReactive<Option<crate::WindowsBackdrop>> for crate::WindowsBackdrop {
    fn into_reactive(self) -> super::Reactive<Option<crate::WindowsBackdrop>> {
        super::Reactive::Static(Some(self))
    }
}

/// A platform's view props as a JS object: each key it knows decoded as a
/// view's own prop of that name is (`HostValue`, whose warnings are
/// logged), other keys left out; `undefined` and `null` none.
fn platform_view_props<T>(
    value: super::JsIn<'_>,
    what: &str,
    read: impl FnOnce(&crate::element::animated::JsonInput<'_>, &mut crate::js::host::HostCx) -> T,
) -> Result<T, super::PropError>
where
    T: Default,
{
    if value.is_nullish() {
        return Ok(T::default());
    }
    if value.kind() != super::JsKind::Object {
        return Err(value.expected(what));
    }
    let json = value.to_json()?;
    let mut cx = crate::js::host::HostCx::default();
    let props = read(&crate::element::animated::JsonInput(Some(&json)), &mut cx);
    for warning in cx.warnings {
        log::warn!(target: "js", "{warning}");
    }
    Ok(props)
}

/// `popupMacos={{ backdrop }}`: a view's `macos={{…}}` (`MacOSProps`), for
/// a component to pass on to a view it builds.
impl super::JsValue for crate::MacOsViewProps {
    fn ts_type(_types: &mut super::TsTypes) -> String {
        "MacOSProps".into()
    }

    fn from_js(value: super::JsIn<'_>) -> Result<Self, super::PropError> {
        platform_view_props(value, "macOS view props", |input, cx| Self {
            backdrop: crate::js::host::field(input, "backdrop", cx),
        })
    }

    /// Props are JS's to give, not to get back.
    fn to_js<'a>(
        &self,
        _host: &'a dyn super::JsHost,
    ) -> Result<super::JsOwned<'a>, super::PropError> {
        Err(super::PropError(
            "macOS view props do not convert back to JS".to_owned(),
        ))
    }
}

/// `popupWindows={{ backdrop }}`: a view's `windows={{…}}`
/// (`WindowsProps`), for a component to pass on to a view it builds.
impl super::JsValue for crate::WindowsViewProps {
    fn ts_type(_types: &mut super::TsTypes) -> String {
        "WindowsProps".into()
    }

    fn from_js(value: super::JsIn<'_>) -> Result<Self, super::PropError> {
        platform_view_props(value, "Windows view props", |input, cx| Self {
            backdrop: crate::js::host::field(input, "backdrop", cx),
        })
    }

    /// Props are JS's to give, not to get back.
    fn to_js<'a>(
        &self,
        _host: &'a dyn super::JsHost,
    ) -> Result<super::JsOwned<'a>, super::PropError> {
        Err(super::PropError(
            "Windows view props do not convert back to JS".to_owned(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        element::{
            AnimatedValue,
            reactive::{Runtime, create_root, signal},
        },
        geometry::{point, px},
        shader::{ShaderUniforms, UniformValue},
    };

    #[test]
    fn curves_accept_point_literals_and_record_constant_coordinates() {
        use Num::Const;

        let drawing = Painter::new()
            .quadratic_curve_to(point(px(1.0), px(2.0)), point(px(3.0), px(4.0)))
            .bezier_curve_to(
                point(px(5.0), px(6.0)),
                point(px(7.0), px(8.0)),
                point(px(9.0), px(10.0)),
            )
            .finish();

        assert!(drawing.slots.is_empty());
        assert_eq!(
            drawing.ops,
            [
                CanvasOp::Path(PathOp::QuadTo([1.0, 2.0, 3.0, 4.0].map(Const))),
                CanvasOp::Path(PathOp::CubicTo([5.0, 6.0, 7.0, 8.0, 9.0, 10.0].map(Const))),
            ]
        );
    }

    #[test]
    fn curves_share_animation_slots_across_control_points_and_endpoints() {
        use Num::{Const, Slot};

        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let executor = std::rc::Rc::new(super::super::task::Executor::default());
        let (_owner, (x, y)) = create_root(|| {
            (
                AnimatedValue::new(&executor, 10.0),
                AnimatedValue::new(&executor, 20.0),
            )
        });
        let drawing = Painter::new()
            .quadratic_curve_to(
                point(CanvasArg::from(&x), 2.0.into()),
                point(3.0.into(), CanvasArg::from(&y)),
            )
            .bezier_curve_to(
                point(CanvasArg::from(&y), 6.0.into()),
                point(7.0.into(), CanvasArg::from(&x)),
                point(CanvasArg::from(&y), 10.0.into()),
            )
            .finish();

        assert_eq!(drawing.slots, [x.node().id(), y.node().id()]);
        assert_eq!(
            drawing.ops,
            [
                CanvasOp::Path(PathOp::QuadTo([Slot(0), Const(2.0), Const(3.0), Slot(1)])),
                CanvasOp::Path(PathOp::CubicTo([
                    Slot(1),
                    Const(6.0),
                    Const(7.0),
                    Slot(0),
                    Slot(1),
                    Const(10.0),
                ])),
            ]
        );
    }

    /// Past the slots a scan finds (a plot's marks, each with values of its
    /// own), a value read again keeps its slot and is held once.
    #[test]
    fn repeated_animated_values_reuse_their_slot_and_are_held_once() {
        use Num::Slot;

        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let executor = std::rc::Rc::new(super::super::task::Executor::default());
        let (_owner, values) = create_root(|| {
            (0..100)
                .map(|i| AnimatedValue::new(&executor, i as f32))
                .collect::<Vec<_>>()
        });
        let mut painter = Painter::new();
        let mut read = Vec::new();
        for pass in 0..3 {
            for (i, v) in values.iter().enumerate() {
                // In a different order each pass.
                let v = if pass == 1 { &values[99 - i] } else { v };
                read.push(painter.num(v));
            }
        }
        assert_eq!(painter.paint(&values[70]), Paint::Slot(70));
        assert_eq!(painter.nodes.len(), 100, "one held node per slot");
        let drawing = painter.finish();
        let ids: Vec<_> = values.iter().map(|v| v.node().id()).collect();
        assert_eq!(drawing.slots, ids);
        let first: Vec<_> = (0..100).map(Slot).collect();
        let reversed: Vec<_> = (0..100).rev().map(Slot).collect();
        assert_eq!(read[..100], first);
        assert_eq!(read[100..200], reversed);
        assert_eq!(read[200..], first);
    }

    /// A painter made from a drawing holds the nodes of that drawing's
    /// slots it reads (once each), as it holds the ones it adds.
    #[test]
    fn a_painter_from_a_drawing_holds_the_values_of_its_slots_it_reads() {
        use Num::Slot;

        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let executor = std::rc::Rc::new(super::super::task::Executor::default());
        let (_owner, values) = create_root(|| {
            (0..3)
                .map(|i| AnimatedValue::new(&executor, i as f32))
                .collect::<Vec<_>>()
        });
        let (x, y, z) = (&values[0], &values[1], &values[2]);
        let mut first = Painter::new();
        first.num(x);
        first.num(y);
        let mut painter = Painter::from(first.finish());
        assert!(painter.nodes.is_empty());

        assert_eq!(
            [
                painter.num(y),
                painter.num(z),
                painter.num(y),
                painter.num(z)
            ],
            [Slot(1), Slot(2), Slot(1), Slot(2)]
        );
        let held = |p: &Painter| p.nodes.iter().map(|n| n.id()).collect::<Vec<_>>();
        assert_eq!(held(&painter), [y.node().id(), z.node().id()]);
        assert_eq!(painter.paint(x), Paint::Slot(0));
        assert_eq!(painter.num(x), Slot(0));
        assert_eq!(
            held(&painter),
            [y.node().id(), z.node().id(), x.node().id()]
        );
    }

    /// `n` animated values, each read by a painter (a plot's marks, each
    /// with values of its own), then read again: what finding their slots
    /// costs as the drawing grows.
    #[test]
    #[ignore]
    fn bench_painter_animated_slots() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let executor = std::rc::Rc::new(super::super::task::Executor::default());
        for n in [1_000, 10_000, 40_000] {
            let (_owner, values) = create_root(|| {
                (0..n)
                    .map(|i| AnimatedValue::new(&executor, i as f32))
                    .collect::<Vec<_>>()
            });
            let runs = if n > 10_000 { 3 } else { 10 };
            let mut best = std::time::Duration::MAX;
            for _ in 0..runs {
                let t = std::time::Instant::now();
                let mut painter = Painter::new();
                for _pass in 0..2 {
                    for v in &values {
                        std::hint::black_box(painter.num(v));
                    }
                }
                let drawing = painter.finish();
                assert_eq!(drawing.slots.len(), n);
                std::hint::black_box(drawing);
                best = best.min(t.elapsed());
            }
            eprintln!("painter: {n} animated values, read twice: best {best:?}");
        }
    }

    fn uniforms(attrs: &super::super::builder::Attrs) -> ShaderUniforms {
        attrs
            .props
            .iter()
            .find_map(|p| match p {
                Prop::Uniforms(u) => Some(u.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    /// The animation nodes released since the last call.
    fn released(executor: &super::super::task::Executor) -> usize {
        executor
            .take_actions()
            .into_iter()
            .filter(|a| {
                matches!(
                    a,
                    super::super::task::Action::Animation(
                        crate::animation::AnimationOp::Release { .. }
                    )
                )
            })
            .count()
    }

    fn value(u: &ShaderUniforms, name: &str) -> Option<UniformValue> {
        u.0.iter()
            .find(|(n, _)| &**n == name)
            .map(|(_, v)| v.clone())
    }

    #[test]
    fn screens_and_modals_take_a_transition_shader() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let source = "struct Uniforms { edge: f32 }\n\
            fn shade(uv: vec2f) -> vec4f {\n    \
            return select(sample_from(uv), sample_to(uv), uv.x < nsh.progress * uniforms.edge);\n}\n";
        let shader = crate::shader::Shader::compile(source).expect("compiles");
        let wipe = crate::shader::TransitionShader::new(shader)
            .uniform("edge", 1.0_f32)
            .duration(std::time::Duration::from_millis(400));
        let expected = crate::shader::NavShaderSpec {
            source: source.into(),
            uniforms: ShaderUniforms(vec![("edge".into(), UniformValue::Number(1.0))]),
            duration: Some(400.0),
        };
        let spec = |attrs: &super::super::builder::Attrs| {
            attrs.props.iter().find_map(|p| match p {
                Prop::TransitionShader(s) => Some(s.clone()),
                _ => None,
            })
        };
        let page = screen().transition_shader(wipe.clone()).0;
        assert_eq!(spec(&page.resolved_attrs()), Some(Some(expected.clone())));
        let dialog = modal().transition_shader(wipe.clone()).0;
        assert_eq!(spec(&dialog.resolved_attrs()), Some(Some(expected.clone())));
        // A binding goes back to the page's or the dialog's own animation.
        let on = signal(true);
        let bound = screen()
            .transition_shader(move || on.get().then(|| wipe.clone()))
            .0;
        assert_eq!(spec(&bound.resolved_attrs()), Some(Some(expected)));
        on.set(false);
        assert_eq!(spec(&bound.resolved_attrs()), Some(None));
    }

    #[test]
    fn uniform_takes_static_bound_and_animated_values() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let executor = std::rc::Rc::new(super::super::task::Executor::default());
        let (value_owner, wave) = create_root(|| AnimatedValue::new(&executor, 0.0));
        let speed = signal(1.0_f32);
        let view = shader()
            .uniform("center", [0.5_f32, 0.5])
            .uniform("wave", &wave)
            .uniform("speed", move || speed.get());
        let node = view.0;

        // The static and animated ones are set at once; the animated one by
        // its node, which the element holds.
        let set = uniforms(&node.attrs);
        assert_eq!(
            value(&set, "center"),
            Some(UniformValue::List(vec![
                UniformValue::Number(0.5),
                UniformValue::Number(0.5)
            ]))
        );
        let id = wave.node().live().expect("live").id();
        assert_eq!(value(&set, "wave"), Some(UniformValue::Animated(id)));
        assert_eq!(
            node.attrs.bound().len(),
            1,
            "the element holds the animated node"
        );
        assert_eq!(
            value(&set, "speed"),
            None,
            "a bound one is applied when resolved"
        );

        // The bound one follows its signal.
        assert_eq!(
            value(&uniforms(&node.resolved_attrs()), "speed"),
            Some(UniformValue::Number(1.0))
        );
        speed.set(2.0);
        assert_eq!(
            value(&uniforms(&node.resolved_attrs()), "speed"),
            Some(UniformValue::Number(2.0))
        );

        // The node outlives the owner of the handle it came from.
        value_owner.dispose();
        assert_eq!(released(&executor), 0, "the view keeps the animated node");
        drop(node);
        assert_eq!(released(&executor), 1, "and lets it go with the view");
    }

    #[test]
    fn setting_another_uniform_keeps_a_list_in_place() {
        let list = vec![UniformValue::Number(2.0); 4];
        let at = list.as_ptr();
        let node = shader().uniform("tint", list).uniform("speed", 1.0_f32).0;
        let [Prop::Uniforms(values)] = node.attrs.props.as_slice() else {
            panic!("the uniform prop")
        };
        let UniformValue::List(list) = &values.0[0].1 else {
            panic!("the tint vector")
        };
        assert_eq!(list.as_ptr(), at);
    }

    #[test]
    fn a_later_uniform_replaces_one_of_the_same_name() {
        let view = shader().uniform("speed", 1.0_f32).uniform("speed", 3.0_f32);
        let set = uniforms(&view.0.attrs);
        assert_eq!(set.0.len(), 1);
        assert_eq!(value(&set, "speed"), Some(UniformValue::Number(3.0)));
    }

    #[test]
    fn web_view_url_scheme_builder_collects_schemes() {
        let web = web_view_html("<img src=\"a:1\">", None)
            .url_scheme("a", |request| request.fail())
            .url_scheme("b", |request| request.fail())
            // Replaces `a`'s handler.
            .url_scheme("A", |request| request.fail())
            // Not a scheme the app may serve: ignored.
            .url_scheme("https", |request| request.fail());
        let schemes: Vec<String> = web
            .0
            .attrs
            .props
            .iter()
            .find_map(|p| match p {
                Prop::Native(NativeProp::UrlSchemes(list)) => {
                    Some(list.iter().map(|s| s.scheme().to_owned()).collect())
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(schemes, ["b", "a"]);
    }
}
