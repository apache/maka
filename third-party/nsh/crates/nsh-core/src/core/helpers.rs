//! Free helpers for props, styles, events and mounting.

use super::*;

/// The URL a web view prop loads at or resolves against, when it is one.
pub(super) fn web_url(prop: &Prop) -> Option<&str> {
    match prop {
        Prop::Native(
            NativeProp::Src(Some(url))
            | NativeProp::BaseUrl(Some(url))
            | NativeProp::Source(
                crate::WebSource::Uri(url)
                | crate::WebSource::Html {
                    base_url: Some(url),
                    ..
                },
            ),
        ) => Some(url),
        _ => None,
    }
}

/// Whether `url` is of a scheme an app may serve itself
/// (`WebView::url_scheme`): none of the web's or the system's.
pub(super) fn app_scheme(url: &str) -> bool {
    url.split_once(':')
        .is_some_and(|(scheme, _)| crate::url_scheme::check_scheme(scheme).is_ok())
}

/// Whether a web view that serves `schemes` may show the page `url` as one
/// of the app's own. The core checks what the app opens, whichever of the
/// schemes it is; the platform keeps the page's own navigations to the
/// scheme the app opened ([`crate::web_resource::AppPage`]).
pub(super) fn serves(
    access: &crate::access::Access,
    schemes: &[crate::web_resource::WebUrlScheme],
    url: &str,
) -> bool {
    access.allows_webviews() && crate::web_resource::served_scheme(url, schemes).is_some()
}

/// The message for a refused URL.
pub(super) fn not_granted(what: &str, uri: &str, capability: &str) -> String {
    let advice = crate::access::grant_advice(uri, capability);
    format!("{what} {uri} is not granted: {advice}")
}

/// The message for a refused media source, read against `base` as
/// `Access::media_url` reads it.
pub(super) fn media_not_granted(what: &str, uri: &str, base: Option<&str>) -> String {
    let advice = crate::access::media_grant_advice(uri, base);
    format!("{what} {uri} is not granted: {advice}")
}

/// A page with nothing to load and no scripts: what a web view whose manual
/// Applies one property to a control.
pub(super) fn apply_native(control: &mut NativeProps, prop: NativeProp) {
    use NativeProp as P;
    match (control, prop) {
        (NativeProps::WebView(p), P::Source(v)) => p.source = v,
        // `src`, `html` and `baseUrl` make one source: `html` shows over
        // `src`, with the base URL set before or after it.
        (NativeProps::WebView(p), P::Src(Some(url))) => {
            if !matches!(p.source, crate::WebSource::Html { .. }) {
                p.source = crate::WebSource::Uri(url.clone());
            }
            p.src = Some(url);
        }
        (NativeProps::WebView(p), P::Src(None)) => {
            p.src = None;
            if matches!(p.source, crate::WebSource::Uri(_)) {
                p.source = crate::WebSource::None;
            }
        }
        (NativeProps::WebView(p), P::Html(Some(html))) => {
            p.source = crate::WebSource::Html {
                html,
                base_url: p.base_url.clone(),
            };
        }
        (NativeProps::WebView(p), P::Html(None)) => {
            if matches!(p.source, crate::WebSource::Html { .. }) {
                p.source = match &p.src {
                    Some(url) => crate::WebSource::Uri(url.clone()),
                    None => crate::WebSource::None,
                };
            }
        }
        (NativeProps::WebView(p), P::BaseUrl(url)) => {
            if let crate::WebSource::Html { base_url, .. } = &mut p.source {
                base_url.clone_from(&url);
            }
            p.base_url = url;
        }
        (NativeProps::WebView(p), P::AllowOrigin(v)) => {
            p.allow_origin = v.and_then(|o| crate::access::WebOrigin::parse(&o).ok());
        }
        (NativeProps::WebView(p), P::AllowNavigation(v)) => {
            p.allow_navigation = v.and_then(|h| crate::access::WebHosts::parse(&h).ok());
        }
        (NativeProps::WebView(p), P::InjectedJavaScript(v)) => p.injected_js = v,
        (NativeProps::WebView(p), P::InjectedJavaScriptBefore(v)) => p.injected_js_before = v,
        (NativeProps::WebView(p), P::UserAgent(v)) => p.user_agent = v,
        (NativeProps::WebView(p), P::Scrollable(v)) => p.scrollable = v,
        (NativeProps::WebView(p), P::JavaScriptEnabled(v)) => p.javascript_enabled = v,
        (NativeProps::WebView(p), P::BackForwardGestures(v)) => p.back_forward_gestures = v,
        (NativeProps::WebView(p), P::Incognito(v)) => p.incognito = v,
        (NativeProps::WebView(p), P::Zoomable(v)) => p.zoomable = v,
        (NativeProps::WebView(p), P::UrlSchemes(v)) => p.url_schemes = v,
        (NativeProps::WebView(p), P::DeferDownloads(v)) => p.defer_downloads = v,
        (NativeProps::Video(p), P::Source(v)) => {
            p.source = match v {
                crate::WebSource::Uri(uri) => Some(uri),
                _ => None,
            }
        }
        (NativeProps::Video(p), P::Src(v)) => p.source = v,
        (NativeProps::Video(p), P::Poster(v)) => p.poster = v,
        (NativeProps::Video(p), P::Paused(v)) => p.paused = v,
        (NativeProps::Video(p), P::Muted(v)) => p.muted = v,
        (NativeProps::Video(p), P::Volume(v)) => p.volume = v.clamp(0.0, 1.0),
        (NativeProps::Video(p), P::Rate(v)) => p.rate = v.max(0.0),
        (NativeProps::Video(p), P::Repeat(v)) => p.repeat = v,
        (NativeProps::Video(p), P::VideoResizeMode(v)) => p.resize_mode = v,
        (NativeProps::Video(p), P::Controls(v)) => p.controls = v,
        (NativeProps::Video(p), P::ProgressInterval(v)) => p.progress_interval_ms = v.max(16.0),
        (NativeProps::Video(p), P::AudioSession(v)) => p.audio_session = v,
        (NativeProps::PluginSurface(p), P::PluginSource(v)) => p.source = v,
        (NativeProps::PluginSurface(p), P::ContentHash(v)) => p.content_hash = v,
        (NativeProps::PluginSurface(p), P::PluginLimits(v)) => p.limits = v.unwrap_or_default(),
        (NativeProps::PluginSurface(p), P::MediaScope(scope)) => {
            p.media = scope.filter(|s| !s.is_empty()).and_then(|scope| {
                let resolve = crate::element::engine_context::<crate::gpu::PluginMediaResolver>()?;
                Some(resolve(&scope))
            });
        }
        _ => {}
    }
}

/// `style` with its font metrics adjusted for the user's text size and
/// weight preferences.
pub(super) fn scaled(
    mut style: ResolvedTextStyle,
    multiplier: f32,
    weight_offset: i16,
) -> ResolvedTextStyle {
    if multiplier != 1.0 {
        style.font_size *= multiplier;
        style.line_height *= multiplier;
    }
    if weight_offset != 0 {
        style.font_weight =
            (i32::from(style.font_weight) + i32::from(weight_offset)).clamp(100, 900) as u16;
    }
    style
}

pub(super) fn root_style(viewport: Size<Points>) -> taffy::Style {
    let mut style = taffy::Style {
        size: taffy::Size {
            width: taffy::Dimension::length(viewport.width.0),
            height: taffy::Dimension::length(viewport.height.0),
        },
        ..Style::default().layout
    };
    crate::style::resolve_normal_alignment(&mut style);
    style
}

/// The hash of a text context's content, attachments and options: it keys
/// the measurement caches.
pub(super) fn text_layout_hash(
    alignments: &crate::AttachmentAlignments,
    text: &crate::AttributedText,
    options: &crate::TextOptions,
    merge_paint_spans: bool,
) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    alignments
        .layout_hash_for(text, merge_paint_spans)
        .hash(&mut h);
    options.indent.map(|indent| indent.0.to_bits()).hash(&mut h);
    h.finish()
}

/// `align` in a layout of direction `rtl`: left and right trade places
/// right to left, as all left / right properties do.
pub(super) fn directed_align(align: TextAlign, rtl: bool) -> TextAlign {
    match (align, rtl) {
        (TextAlign::Left, true) => TextAlign::Right,
        (TextAlign::Right, true) => TextAlign::Left,
        (align, _) => align,
    }
}

/// The press events.
/// The gestures and touches a view handles besides presses: one with a
/// handler of them is something the user moves (a draggable ball), which a
/// terminal keeps (`terminal_layout::Role::interactive`).
pub(super) const HANDLED: [EventKind; 7] = [
    EventKind::PanStart,
    EventKind::PanEnd,
    EventKind::PinchStart,
    EventKind::PinchEnd,
    EventKind::RotationStart,
    EventKind::RotationEnd,
    EventKind::Touch,
];

pub(super) const PRESSES: [EventKind; 4] = [
    EventKind::Press,
    EventKind::LongPress,
    EventKind::PressDown,
    EventKind::PressUp,
];

/// The events a `disabled` view does not mount ([`Node::mounted_events`]).
pub(super) const DISABLED_OFF: [EventKind; 9] = [
    EventKind::Press,
    EventKind::LongPress,
    EventKind::PressDown,
    EventKind::PressUp,
    EventKind::AuxClick,
    EventKind::ContextMenu,
    EventKind::FileDragEnter,
    EventKind::FileDragLeave,
    EventKind::FileDrop,
];

/// Whether `disabled` changes what a view with `events` mounts.
pub(super) fn disabling_changes(events: EventMask) -> bool {
    DISABLED_OFF.iter().any(|&e| events.contains(e))
}

/// Whether `align` moves the baseline an attachment stands on (`sub`,
/// `super`, a length) rather than placing it by the font's edges: the
/// core stands it on the baseline with that shift
/// ([`crate::AttachmentAlignments::shift`]).
pub(super) fn is_baseline_shift(align: crate::style::VerticalAlign) -> bool {
    use crate::style::VerticalAlign;
    matches!(
        align,
        VerticalAlign::Sub
            | VerticalAlign::Super
            | VerticalAlign::Length(_)
            | VerticalAlign::Percent(_)
    )
}

/// A span's horizontal padding at its first and last character, in
/// points (its block is right to left when `rtl`). Percentages, of no box
/// a span has, count as none.
pub(super) fn span_padding(node: &Node, rtl: bool) -> (f32, f32) {
    let Some(style) = node.rare().base_layout.as_deref() else {
        return (0.0, 0.0);
    };
    let len = |p: taffy::LengthPercentage| match p.into_raw().tag() {
        taffy::CompactLength::LENGTH_TAG => p.into_raw().value().max(0.0),
        _ => 0.0,
    };
    let (left, right) = (len(style.padding.left), len(style.padding.right));
    if rtl { (right, left) } else { (left, right) }
}

/// A span's top and bottom padding, which only its background takes (as
/// a CSS inline box's): the line keeps its height. Percentages count as
/// none.
pub(super) fn span_vertical_padding(node: &Node) -> (Points, Points) {
    let Some(style) = node.rare().base_layout.as_deref() else {
        return (Points::ZERO, Points::ZERO);
    };
    let len = |p: taffy::LengthPercentage| match p.into_raw().tag() {
        taffy::CompactLength::LENGTH_TAG => Points(p.into_raw().value().max(0.0)),
        _ => Points::ZERO,
    };
    (len(style.padding.top), len(style.padding.bottom))
}

/// The background a nested text's view style gives its characters.
pub(super) fn span_background(
    style: &ViewStyle,
    node: NodeId,
) -> Option<crate::text::TextBackground> {
    (style.background_color.0 & 0xff != 0).then_some(crate::text::TextBackground {
        color: style.background_color,
        radius: style.border_radius.max(Points::ZERO),
        node,
        top: Points::ZERO,
        bottom: Points::ZERO,
    })
}

/// Whether a span with `events` takes presses (a link in its text block).
pub(super) fn pressable(events: EventMask) -> bool {
    PRESSES.iter().any(|&e| events.contains(e))
}

/// `content` with a line break after every [`MEASURED_RUN`] characters of
/// a run without a line-break opportunity, as a multiline input's value is measured.
///
/// Line breakers search back over the whole run for a break opportunity
/// at the end of every line they lay out (CoreText through ICU), so one
/// long run (minified JSON, Base64) costs time quadratic in its length:
/// 13 s to measure a 474 KB minified JSON on an Apple silicon Mac, on the
/// engine thread, at every edit. Broken into runs of 1024 it takes 47 ms. The
/// input shows and reports its own text; the measured height can only
/// grow by a line per break, and text without such runs is measured as is.
pub(super) fn broken_runs(content: &str) -> std::borrow::Cow<'_, str> {
    let mut broken: Option<String> = None;
    let (mut start, mut from) = (0, 0);
    for (end, _) in unicode_linebreak::linebreaks(content) {
        let mut run = 0;
        for (offset, c) in content[start..end].char_indices() {
            let i = start + offset;
            // The final character may itself provide the break (space or
            // newline). Do not introduce another line immediately before it.
            if run == MEASURED_RUN && i + c.len_utf8() < end {
                let broken = broken.get_or_insert_with(|| {
                    String::with_capacity(content.len() + content.len() / MEASURED_RUN)
                });
                broken.push_str(&content[from..i]);
                broken.push('\n');
                (run, from) = (0, i);
            }
            run += 1;
        }
        start = end;
    }
    match broken {
        Some(mut broken) => {
            broken.push_str(&content[from..]);
            broken.into()
        }
        None => content.into(),
    }
}

/// A visual style being installed on a node ([`Core::install_style`]):
/// resolved for it alone (`T`, [`Core::set_style`]) or shared with the nodes
/// whose classes resolved alike (`Option<Rc<T>>`, `None` the default,
/// [`classes::ResolvedClassStyle`]). Generic rather than an enum so that a
/// shared style moves as a pointer, not as large as an owned one.
pub(super) trait StyleSlot<T: SharedDefault>: Sized {
    fn get(&self) -> &T;
    /// Whether `held` holds it already (by pointer first for a shared one).
    fn same(&self, held: &Sparse<T>) -> bool;
    fn install(self, held: &mut Sparse<T>);
}

impl<T: SharedDefault + Clone> StyleSlot<T> for T {
    fn get(&self) -> &T {
        self
    }

    fn same(&self, held: &Sparse<T>) -> bool {
        **held == *self
    }

    fn install(self, held: &mut Sparse<T>) {
        held.set(self);
    }
}

impl<T: SharedDefault + Clone> StyleSlot<T> for Option<Rc<T>> {
    fn get(&self) -> &T {
        self.as_deref().unwrap_or_else(|| T::shared_default())
    }

    fn same(&self, held: &Sparse<T>) -> bool {
        match (&held.0, self) {
            (None, None) => true,
            (Some(a), Some(b)) => Rc::ptr_eq(a, b) || **a == **b,
            (Some(a), None) => **a == *T::shared_default(),
            (None, Some(b)) => *T::shared_default() == **b,
        }
    }

    fn install(self, held: &mut Sparse<T>) {
        held.0 = self;
    }
}

/// The layout style being installed on a node, [`StyleSlot`]'s
/// counterpart: `taffy::Style` or a shared `Rc<taffy::Style>`.
pub(super) trait LayoutSlot: Sized {
    fn get(&self) -> &taffy::Style;
    /// The node's own copy to adjust (`env()`, insets).
    fn to_mut(&mut self) -> &mut taffy::Style;
    fn into_owned(self) -> taffy::Style;
    /// Makes it `node`'s style in `tree`; whether that changed it.
    fn set_on<C>(self, tree: &mut LayoutTree<C>, node: LayoutId) -> bool;
}

impl LayoutSlot for taffy::Style {
    fn get(&self) -> &taffy::Style {
        self
    }

    fn to_mut(&mut self) -> &mut taffy::Style {
        self
    }

    fn into_owned(self) -> taffy::Style {
        self
    }

    fn set_on<C>(self, tree: &mut LayoutTree<C>, node: LayoutId) -> bool {
        tree.set_style(node, self)
    }
}

impl LayoutSlot for Rc<taffy::Style> {
    fn get(&self) -> &taffy::Style {
        self
    }

    fn to_mut(&mut self) -> &mut taffy::Style {
        Rc::make_mut(self)
    }

    fn into_owned(self) -> taffy::Style {
        Rc::unwrap_or_clone(self)
    }

    fn set_on<C>(self, tree: &mut LayoutTree<C>, node: LayoutId) -> bool {
        tree.set_style_shared(node, self)
    }
}

/// What [`Core::install_style`] makes a node's style: a resolved
/// [`Style`] after [`prepare_layout`] and [`clip_overflow`].
pub(super) struct StyleRecord<L, V, X> {
    pub(super) layout: L,
    pub(super) view: V,
    pub(super) text: X,
    pub(super) paint: Option<Rc<PaintStyle>>,
    pub(super) animated: Vec<(AnimationProp, crate::animation::NodeId)>,
    /// A sticky box's insets, taken out of its layout.
    pub(super) sticky: Option<taffy::Rect<taffy::LengthPercentageAuto>>,
    pub(super) perspective: Option<Points>,
    pub(super) object_fit: Option<ResizeMode>,
    pub(super) wants_fixed: bool,
    pub(super) env: crate::style::EnvEdges,
    pub(super) z_index: i32,
    pub(super) vertical_align: crate::style::VerticalAlign,
    pub(super) has_logical: bool,
    pub(super) rtl: bool,
}

/// What a resolved layout takes before it is installed, for `rtl`
/// ([`Core::set_style`], [`Core::resolved_styles`]): CSS's `normal`
/// alignment resolved and its start / end sides placed. A sticky box's insets
/// say where it sticks, not where it is laid out: they are taken out and
/// returned.
pub(super) fn prepare_layout(
    layout: &mut taffy::Style,
    view: &mut ViewStyle,
    logical: &crate::style::Logical,
    pending: &mut crate::style::Pending,
    rtl: bool,
) -> Option<taffy::Rect<taffy::LengthPercentageAuto>> {
    crate::style::resolve_normal_alignment(layout);
    crate::style::apply_direction(
        layout,
        view,
        logical,
        &pending.logical_overrides,
        Some(&mut pending.env),
        rtl,
    );
    pending.sticky_position.then(|| {
        let auto = taffy::LengthPercentageAuto::auto();
        std::mem::replace(
            &mut layout.inset,
            taffy::Rect {
                left: auto,
                right: auto,
                top: auto,
                bottom: auto,
            },
        )
    })
}

/// `overflow: "hidden"` clips in layout as well as in paint: what a box
/// clips away must not reach an enclosing scroll view's content size, or a
/// child laid out wider than its box and scaled down with a transform
/// (transforms do not affect layout) leaves the scroll view scrollable across
/// its own axis. `Clip`, not `Hidden`: both stop the overflow from
/// propagating, but `Hidden` is a scroll container in CSS and would also make
/// the box's automatic minimum size as a flex or grid item 0, which clipping
/// the paint must not do. Set here rather than while parsing the style so that
/// what `overflow` sets as a style stays what it was.
pub(super) fn clip_overflow(layout: &mut taffy::Style, clip: bool) {
    let clip = if clip {
        taffy::Overflow::Clip
    } else {
        taffy::Overflow::Visible
    };
    layout.overflow = taffy::Point { x: clip, y: clip };
}

/// `Rc` equality, by pointer first.
pub(super) fn opt_rc_eq<T: PartialEq>(a: Option<&Rc<T>>, b: Option<&Rc<T>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Rc::ptr_eq(a, b) || **a == **b,
        _ => false,
    }
}

/// The empty text every text leaf starts with, shared: a nested run of
/// text is a text leaf that never gets content of its own, and an empty
/// text per leaf would stay allocated for each.
pub(super) fn empty_text() -> Arc<AttributedText> {
    crate::pooled_thread_local! {
        static EMPTY: Arc<AttributedText> = Arc::default();
    }
    EMPTY.with(Arc::clone)
}

/// What a leaf of `kind` measures with, if anything: texts and inputs (an
/// input measures like a text block holding its text or placeholder) their
/// text, images their image, native components the size they report.
pub(super) fn leaf_context<P>(kind: Kind, merge_paint_spans: bool) -> Option<LeafContext<P>> {
    match kind {
        Kind::Text | Kind::Input => Some(LeafContext::Text(Box::new(TextContext::new_for(
            empty_text(),
            merge_paint_spans,
        )))),
        Kind::Image => Some(LeafContext::Image(None)),
        Kind::Native => Some(LeafContext::Native(None)),
        _ => None,
    }
}

/// What a mount item changed of what shows, for the shaders that read what
/// is behind them ([`Core::mark_shader_inputs`]).
pub(super) enum Shown {
    /// Nothing that shows: input, accessibility, the pictures' own marks,
    /// animated values (they reach the views on the UI thread, whose
    /// platform pictures the backdrops again), views leaving (their old
    /// parents stand in for them: `unlinked_from`).
    Nothing,
    /// What a view shows, or where.
    View(NodeId),
    /// Anything, anywhere: the appearance, the order of the tree, a
    /// transition. An item not known here is one, to be safe.
    Everywhere,
}

pub(super) fn shown_by(item: &MountItem) -> Shown {
    use MountItem as M;
    match item {
        M::Events { .. }
        | M::Keymap(_)
        | M::Gestures { .. }
        | M::AccessibilityLabel { .. }
        | M::ShaderInput { .. }
        | M::LayoutAnimation(_)
        | M::Animation(_)
        | M::ComponentPropSlots { .. }
        | M::TrackStates { .. }
        | M::InputContent { .. }
        | M::Remove { .. }
        | M::Delete { .. } => Shown::Nothing,
        M::Insert { child, .. } => Shown::View(*child),
        M::ProjectStates { id, .. }
        | M::ScrollConfig { id, .. }
        | M::ScrollBy { id, .. }
        | M::StickyCells { id, .. }
        | M::ScrollBehavior { id, .. }
        | M::Refreshing { id, .. }
        | M::AnimationBindings { id, .. }
        | M::ScreenConfig { id, .. }
        | M::ModalConfig { id, .. } => Shown::View(*id),
        M::Command { id, command } => {
            use crate::ops::Command as C;
            match command {
                // Outside the window's content: the system's, the app's,
                // another program's.
                C::ExitApp
                | C::PostMessage { .. }
                | C::PluginMessage(_)
                | C::PluginBinary(_)
                | C::SetPointerLock(_)
                | C::SendInput { .. }
                | C::SetJsResponder { .. }
                | C::ClearJsResponder
                | C::Announce { .. }
                | C::ImageInfo { .. }
                | C::AccessibilityFocus
                | C::Measure { .. }
                | C::MeasureScrollPosition { .. }
                | C::SetClipboard { .. }
                | C::SetClipboardItem(_)
                | C::ReadClipboard { .. }
                | C::SetClipboardImage { .. }
                | C::ReadClipboardImage { .. }
                | C::ReadClipboardFiles { .. }
                | C::PickImages { .. }
                | C::PickFiles { .. }
                | C::OpenUrl { .. }
                | C::OpenAppSettings { .. }
                | C::PickScreenColor { .. }
                | C::RenderCanvas { .. }
                | C::FileRequest { .. }
                | C::Audio { .. }
                | C::Notification { .. }
                | C::Desktop { .. }
                | C::HostCall { .. }
                | C::HostPost { .. } => Shown::Nothing,
                // The design tokens: every view's colors.
                C::Tokens { .. } => Shown::Everywhere,
                _ => Shown::View(*id),
            }
        }
        item => item.view().map_or(Shown::Everywhere, Shown::View),
    }
}

/// What collecting a text block's text gathers about its attachments, and
/// what it places them by.
pub(super) struct TextCollectAcc<'a, 'b> {
    pub(super) out: &'a mut AttributedText,
    pub(super) parts: &'a mut TextAttachments<'b>,
    pub(super) sources: &'a mut SourceCollector,
}

pub(super) struct TextAttachments<'a> {
    /// Where each sits in its line.
    pub(super) alignments: crate::AttachmentAlignments,
    /// The empty attachments standing for spans' horizontal padding.
    pub(super) spacers: Vec<u32>,
    /// The baselines of their own the views holding text stand by
    /// ([`Core::attachment_baselines`]).
    pub(super) baselines: &'a [(Key, Points)],
    /// The first of `baselines` not met yet: they are in the attachments'
    /// order ([`Core::attachments_of`]).
    pub(super) next_baseline: usize,
}
