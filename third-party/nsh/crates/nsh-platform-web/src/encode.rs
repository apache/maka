//! Mount batches as the JSON the DOM mounter (`web/nsh.js`, `apply`)
//! reads: one array per batch, one array per item, `[op, id, ...]`. Visual
//! styles are turned into CSS here, so JS only assigns them: each distinct
//! CSS text is a class, `nsh-` and 8 hex digits of its hash
//! ([`class_key`]), defined once per page (`["css", name, text]`, before
//! the first item that uses it), so the browser parses it once, elements
//! carry no inline style but their geometry, and batches carry names.
//!
//! Native animation items stay in Rust ([`crate::animation::UiAnimation`]); the DOM
//! gets their results each frame.

use std::{cell::RefCell, fmt::Write as _, sync::Arc};

use nsh_core::{
    BorderStyle, ClipPath, Color, Command, EventKind, EventMask, Filter, FontSmoothing, Gradient,
    GradientKind, GradientSize, ImageSource, InputConfig, Keyframes, LayoutCurve, LayoutTransition,
    MountItem, NativeProps, ObjectPosition, Points, ResizeMode, ScreenAnimation, ScrollBehavior,
    ViewKind, ViewProps, ViewStyle, WebSource,
    canvas::FillRule,
    element::{PropEnum, Spring},
    geometry::{DefiniteLength, Percentage, REM_SIZE, Radians, Size, relative},
    shader::ShaderLayer,
};
use rustc_hash::FxHashMap;

use crate::text::{WebLayout, css_font, font_variant_numeric};

mod input;
mod transform;

pub(crate) use transform::{css_transform, inline_transform};

/// JSON output.
pub(crate) struct Out {
    pub(crate) s: String,
    first: bool,
    /// The classes this batch releases, `,"name"` each (`Out::finish`).
    released: String,
}

impl Out {
    pub(crate) fn new() -> Self {
        Out {
            s: String::from("["),
            first: true,
            released: String::new(),
        }
    }

    /// Starts item `op`.
    fn item(&mut self, op: &str) -> &mut Self {
        if !self.first {
            self.s.push(',');
        }
        self.first = false;
        self.s.push_str("[\"");
        self.s.push_str(op);
        self.s.push('"');
        self
    }

    fn end(&mut self) {
        self.s.push(']');
    }

    fn num(&mut self, n: impl Into<f64>) -> &mut Self {
        let n = n.into();
        self.s.push(',');
        if n.is_finite() {
            // Points need no more than 1/1000 precision.
            let r = (n * 1000.0).round() / 1000.0;
            let _ = write!(self.s, "{r}");
        } else {
            self.s.push_str("null");
        }
        self
    }

    fn str(&mut self, v: &str) -> &mut Self {
        self.s.push(',');
        push_str(&mut self.s, v);
        self
    }

    fn opt_str(&mut self, v: Option<&str>) -> &mut Self {
        match v {
            Some(v) => self.str(v),
            None => self.raw("null"),
        }
    }

    fn bool(&mut self, v: bool) -> &mut Self {
        self.raw(if v { "true" } else { "false" })
    }

    fn raw(&mut self, json: &str) -> &mut Self {
        self.s.push(',');
        self.s.push_str(json);
        self
    }

    pub(crate) fn finish(mut self) -> String {
        CLASSES.with(|c| c.borrow_mut().release_unused(&mut self.released));
        if !self.released.is_empty() {
            // Last: the batch's items no longer use them.
            let released = std::mem::take(&mut self.released);
            self.item("uncss");
            self.s.push_str(&released);
            self.end();
        }
        self.s.push(']');
        self.s
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.first
    }

    /// An animation output: `["a", id, prop, value]`.
    pub(crate) fn animation(&mut self, id: u32, prop: &str, value: &str) {
        self.item("a").num(id).str(prop).str(value).end();
    }

    /// A view's bound opacity and transform handed to the compositor:
    /// `["w", id, start, ms, keyframes]`, sampled from `start` (the frame
    /// time, ms) for `ms`; `ms` 0 cancels it.
    pub(crate) fn handoff(&mut self, id: u32, start: f64, ms: f64, keyframes: &str) {
        self.item("w").num(id).num(start).num(ms);
        self.s.push(',');
        self.s.push_str(if keyframes.is_empty() {
            "null"
        } else {
            keyframes
        });
        self.end();
    }
}

/// New classes a view may define before its styles get rules of their own,
/// which are replaced as they change: a style animated from JS (a new CSS
/// text every frame) must not grow the stylesheet by a rule a frame.
const OWN_RULES_AFTER: u8 = 16;

/// Shared classes no view uses that stay defined (a view that takes one
/// again costs nothing) until they outnumber the used ones and this many.
const KEEP_UNUSED: usize = 256;

/// The style classes defined in the page, and which of them each view uses.
#[derive(Default)]
struct Classes {
    shared: SharedClasses,
    /// What each view's styles use, by node id, until it is deleted. A map,
    /// not a `Vec` by id: the engine never reuses an id, so a `Vec` would
    /// grow with every view the page ever had.
    views: FxHashMap<u32, ViewClasses>,
}

/// Forgets every class: the app stopped, and `nsh.js` releases what this
/// engine defined (`releaseClasses`), so the next app defines what it uses.
pub(crate) fn forget_classes() {
    CLASSES.with(|c| *c.borrow_mut() = Classes::default());
}

/// The shared classes defined in the page.
#[derive(Default)]
struct SharedClasses {
    /// Class key -> its definition.
    defined: FxHashMap<u32, Defined>,
    /// How many of `defined` no view part uses.
    unused: usize,
}

struct Defined {
    /// A second hash of its text, which tells a collision.
    hash: u64,
    /// How many view parts use it.
    users: u32,
}

/// The classes of a view's styles.
#[derive(Default)]
struct ViewClasses {
    /// How many classes it defined.
    defined: u8,
    /// The parts that have a rule of their own (`Part::own_bit`); those of
    /// its text styles are below `own_texts`.
    own: u8,
    own_texts: usize,
    /// The shared class of each part.
    view: Option<u32>,
    border: Option<u32>,
    selection: Option<u32>,
    field: Option<u32>,
    texts: Vec<Option<u32>>,
}

impl ViewClasses {
    fn slot(&mut self, part: Part) -> &mut Option<u32> {
        match part {
            Part::View => &mut self.view,
            Part::Border => &mut self.border,
            Part::Selection => &mut self.selection,
            Part::Field => &mut self.field,
            Part::Text(i) => {
                if self.texts.len() <= i {
                    self.texts.resize(i + 1, None);
                }
                &mut self.texts[i]
            }
        }
    }

    fn own_rule(&mut self, part: Part) {
        match part {
            Part::Text(i) => self.own_texts = self.own_texts.max(i + 1),
            _ => self.own |= part.own_bit(),
        }
    }
}

impl SharedClasses {
    /// A view part takes class `key`.
    fn take(&mut self, key: u32) {
        if let Some(d) = self.defined.get_mut(&key) {
            if d.users == 0 {
                self.unused -= 1;
            }
            d.users += 1;
        }
    }

    /// A view part leaves class `key`.
    fn leave(&mut self, key: u32) {
        if let Some(d) = self.defined.get_mut(&key) {
            d.users -= 1;
            if d.users == 0 {
                self.unused += 1;
            }
        }
    }
}

impl Classes {
    /// Part `part` of view `id` now has `class`.
    fn set(&mut self, id: u32, part: Part, class: Class) {
        let view = match class {
            // A view that never had a class gets no entry.
            Class::None => match self.views.get_mut(&id) {
                Some(view) => view,
                None => return,
            },
            _ => self.views.entry(id).or_default(),
        };
        let key = match class {
            Class::Shared(key) => Some(key),
            Class::Own(..) => {
                view.own_rule(part);
                None
            }
            Class::None => None,
        };
        let old = std::mem::replace(view.slot(part), key);
        if old != key {
            if let Some(key) = key {
                self.shared.take(key);
            }
            if let Some(old) = old {
                self.shared.leave(old);
            }
        }
    }

    /// View `id`'s text has `n` styles: those after are gone.
    fn end_texts(&mut self, id: u32, n: usize) {
        let Some(view) = self.views.get_mut(&id) else {
            return;
        };
        if view.texts.len() > n {
            for key in view.texts.drain(n..).flatten() {
                self.shared.leave(key);
            }
        }
    }

    /// Releases the shared classes no view uses, as `,"name"` each, once
    /// they outnumber the used ones and [`KEEP_UNUSED`].
    fn release_unused(&mut self, out: &mut String) {
        let shared = &mut self.shared;
        let used = shared.defined.len() - shared.unused;
        if shared.unused <= KEEP_UNUSED.max(used) {
            return;
        }
        shared.defined.retain(|&key, d| {
            if d.users == 0 {
                out.push(',');
                push_class_name(out, Class::Shared(key));
            }
            d.users > 0
        });
        shared.unused = 0;
    }
}

thread_local! {
    static CLASSES: RefCell<Classes> = RefCell::new(Classes::default());
}

/// The key of the class of CSS text `css`: its 32-bit FNV-1a hash (as
/// `nsh.js` computes the names of the classes it makes itself).
fn class_key(css: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in css.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// The 64-bit FNV-1a hash of `css`, which two texts with the same
/// [`class_key`] hardly share.
fn text_hash(css: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in css.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// The class of a style.
#[derive(Clone, Copy)]
enum Class {
    /// No CSS.
    None,
    /// By content: `nsh-<8 hex digits of the key>`.
    Shared(u32),
    /// A view's own rule (`nsh.js` puts its player's prefix in front).
    Own(u32, Part),
}

/// Which of a view's styles.
#[derive(Clone, Copy)]
enum Part {
    View,
    Border,
    Text(usize),
    Selection,
    Field,
}

impl Part {
    /// Its bit in `ViewClasses::own` (none for text styles, which count).
    fn own_bit(self) -> u8 {
        match self {
            Part::View => 1,
            Part::Border => 2,
            Part::Selection => 4,
            Part::Field => 8,
            Part::Text(_) => 0,
        }
    }
}

impl Out {
    /// The class of `css`, style `part` of view `id`, defining it first
    /// when the page does not have it.
    fn class(&mut self, id: u32, part: Part, css: &str) -> Class {
        if css.is_empty() {
            return self.no_class(id, part);
        }
        let key = class_key(css);
        let hash = text_hash(css);
        // `Some(new)`: shared, `new` when the page does not have it yet;
        // `None`: the view's own rule.
        let (class, new) = CLASSES.with(|c| {
            let mut c = c.borrow_mut();
            let c = &mut *c;
            let new = match c.shared.defined.get(&key) {
                Some(d) if d.hash == hash => Some(false),
                // Another text has this name.
                Some(_) => None,
                None => {
                    let view = c.views.entry(id).or_default();
                    if view.defined >= OWN_RULES_AFTER {
                        None
                    } else {
                        view.defined += 1;
                        // Unused until `set` gives it its first user.
                        c.shared.defined.insert(key, Defined { hash, users: 0 });
                        c.shared.unused += 1;
                        Some(true)
                    }
                }
            };
            let class = match new {
                Some(_) => Class::Shared(key),
                None => Class::Own(id, part),
            };
            c.set(id, part, class);
            (class, new)
        });
        if new != Some(false) {
            self.item("css");
            self.class_arg(class).str(css).end();
        }
        class
    }

    /// Part `part` of view `id` has no CSS (it has no class).
    fn no_class(&mut self, id: u32, part: Part) -> Class {
        CLASSES.with(|c| c.borrow_mut().set(id, part, Class::None));
        Class::None
    }

    fn push_class(&mut self, class: Class) {
        push_class_name(&mut self.s, class);
    }

    /// Appends a class (after [`Out::class`]).
    fn class_arg(&mut self, class: Class) -> &mut Self {
        self.s.push(',');
        self.push_class(class);
        self
    }
}

/// `class`'s name as JSON (null for none).
fn push_class_name(out: &mut String, class: Class) {
    let _ = match class {
        Class::None => write!(out, "null"),
        Class::Shared(key) => write!(out, "\"nsh-{key:08x}\""),
        Class::Own(id, Part::View) => write!(out, "\"i{id}\""),
        Class::Own(id, Part::Border) => write!(out, "\"i{id}b\""),
        Class::Own(id, Part::Text(i)) => write!(out, "\"i{id}t{i}\""),
        Class::Own(id, Part::Selection) => write!(out, "\"i{id}s\""),
        Class::Own(id, Part::Field) => write!(out, "\"i{id}f\""),
    };
}

impl Out {
    /// View `id` was deleted: the classes it used are released, its own
    /// rules in this batch (no other view has them), shared ones once
    /// unused ones are many (`Classes::release_unused`).
    fn forget_view(&mut self, id: u32) {
        let Some(view) = CLASSES.with(|c| {
            let mut c = c.borrow_mut();
            let view = c.views.remove(&id)?;
            for key in [view.view, view.border, view.selection, view.field]
                .into_iter()
                .chain(view.texts.iter().copied())
                .flatten()
            {
                c.shared.leave(key);
            }
            Some(view)
        }) else {
            return;
        };
        let out = &mut self.released;
        for part in [Part::View, Part::Border, Part::Selection, Part::Field] {
            if view.own & part.own_bit() != 0 {
                out.push(',');
                push_class_name(out, Class::Own(id, part));
            }
        }
        for i in 0..view.own_texts {
            out.push(',');
            push_class_name(out, Class::Own(id, Part::Text(i)));
        }
    }
}

/// `events` as the names of their props: `["onPress", ...]`.
fn push_events(s: &mut String, events: EventMask) {
    s.push('[');
    let mut first = true;
    for kind in EventKind::ALL {
        if events.contains(*kind) {
            if !first {
                s.push(',');
            }
            first = false;
            push_str(s, kind.prop_name());
        }
    }
    s.push(']');
}

pub(crate) fn push_str(out: &mut String, v: &str) {
    out.push('"');
    for c in v.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn json_str(v: &str) -> String {
    let mut s = String::new();
    push_str(&mut s, v);
    s
}

/// A CSS color.
pub(crate) fn css_color(c: Color) -> String {
    let v = c.0;
    let (r, g, b, a) = (v >> 24, (v >> 16) & 0xff, (v >> 8) & 0xff, v & 0xff);
    if a == 255 {
        format!("#{:02x}{:02x}{:02x}", r, g, b)
    } else {
        format!("rgba({r},{g},{b},{:.3})", a as f32 / 255.0)
    }
}

/// `FooBar` (a `Debug` name) as `foo-bar`.
fn kebab(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_uppercase() {
            if i > 0 {
                out.push('-');
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn enum_name(v: &impl PropEnum) -> &'static str {
    v.js_name()
}

fn origin(o: DefiniteLength) -> String {
    match o {
        DefiniteLength::Absolute(v) => format!("{}px", v.to_points(REM_SIZE).0),
        DefiniteLength::Fraction(f) => format!("{}%", f.0 * 100.0),
    }
}

/// The CSS of `g`. Without lengths, the stops the core resolves, so the
/// browser places them as every platform does (a negative stop at 0);
/// with lengths, the stops as written (lengths in pixels), which only the
/// box resolves.
fn gradient(g: &Gradient) -> String {
    let stops: Vec<String> = if g.has_lengths() {
        g.stops
            .iter()
            .map(|s| match s.position {
                Some(DefiniteLength::Fraction(p)) => {
                    format!("{} {}%", css_color(s.color), p.0 * 100.0)
                }
                Some(DefiniteLength::Absolute(a)) => {
                    format!("{} {}px", css_color(s.color), a.to_points(REM_SIZE).0)
                }
                None => css_color(s.color),
            })
            .collect()
    } else {
        g.resolved_stops(Size::default())
            .iter()
            .map(|(c, p)| format!("{} {}%", css_color(*c), p.0 * 100.0))
            .collect()
    };
    let stops = stops.join(", ");
    let repeating = if g.repeating { "repeating-" } else { "" };
    match g.kind {
        GradientKind::Linear { angle } => {
            format!("{repeating}linear-gradient({}deg, {stops})", degrees(angle))
        }
        GradientKind::LinearCorner { right, bottom } => format!(
            "{repeating}linear-gradient(to {} {}, {stops})",
            if bottom { "bottom" } else { "top" },
            if right { "right" } else { "left" }
        ),
        GradientKind::Radial { circle, size, x, y } => {
            let size = match size {
                GradientSize::ClosestSide => "closest-side",
                GradientSize::ClosestCorner => "closest-corner",
                GradientSize::FarthestSide => "farthest-side",
                GradientSize::FarthestCorner => "farthest-corner",
            };
            format!(
                "{repeating}radial-gradient({} {size} at {}% {}%, {stops})",
                if circle { "circle" } else { "ellipse" },
                x.0 * 100.0,
                y.0 * 100.0
            )
        }
        GradientKind::Conic { from, x, y } => format!(
            "{repeating}conic-gradient(from {}deg at {}% {}%, {stops})",
            degrees(from),
            x.0 * 100.0,
            y.0 * 100.0
        ),
    }
}

/// An angle in CSS degrees, rounded to 1e-4 so that whole degrees are
/// written as the style wrote them (radians to degrees in `f32` can be an
/// ulp off).
fn degrees(a: Radians) -> f32 {
    (a.to_degrees() * 1e4).round() / 1e4
}

fn filters(list: &[Filter]) -> String {
    let mut out = String::new();
    for f in list {
        if !out.is_empty() {
            out.push(' ');
        }
        let _ = match *f {
            Filter::Blur(v) => write!(out, "blur({}px)", v.0),
            Filter::Brightness(v) => write!(out, "brightness({v})"),
            Filter::Contrast(v) => write!(out, "contrast({v})"),
            Filter::Grayscale(v) => write!(out, "grayscale({v})"),
            Filter::HueRotate(v) => write!(out, "hue-rotate({}deg)", degrees(v)),
            Filter::Invert(v) => write!(out, "invert({v})"),
            Filter::Opacity(v) => write!(out, "opacity({v})"),
            Filter::Saturate(v) => write!(out, "saturate({v})"),
            Filter::Sepia(v) => write!(out, "sepia({v})"),
            Filter::DropShadow {
                offset_x,
                offset_y,
                blur,
                color,
            } => write!(
                out,
                "drop-shadow({}px {}px {}px {})",
                offset_x.0,
                offset_y.0,
                blur.0,
                css_color(color)
            ),
        };
    }
    out
}

use motion::{bezier, sampled_easing};
mod motion;

/// The CSS of a view's visual style, and of its border overlay (drawn
/// over the children, as UIKit draws layer borders; also keeps borders
/// out of the content box, which layout already placed). The overlay's has
/// the inset shadows too, which `nsh.js` draws under the children
/// (`placeInset`).
pub(crate) fn view_css(s: &ViewStyle) -> (String, Option<String>) {
    let mut css = String::new();
    if !s.background_color.is_transparent() {
        let _ = write!(css, "background-color:{};", css_color(s.background_color));
    }
    let radii: [f32; 4] = s
        .corner_radius
        .to_array()
        .map(|r| r.unwrap_or(s.border_radius).0);
    let radius = if radii.iter().any(|&r| r > 0.0) {
        format!(
            "border-radius:{}px {}px {}px {}px;",
            radii[0], radii[1], radii[2], radii[3]
        )
    } else {
        String::new()
    };
    css.push_str(&radius);
    if s.animation.is_some() {
        // Keyframes multiply the view's opacity (`--nsh-ko`, `nsh.js`).
        let _ = write!(css, "opacity:calc({}*var(--nsh-ko));", s.opacity);
    } else if s.opacity < 1.0 {
        let _ = write!(css, "opacity:{};", s.opacity);
    }
    // `clip`, not `hidden`: a hidden box is still a scroll container, which
    // the browser scrolls to bring a focused field into view, moving
    // content away from where the core laid it out.
    if s.overflow_hidden {
        css.push_str("overflow:clip;");
    }
    let bordered = s.borders.widths.any(|&w| w > Points::ZERO);
    // Inset shadows of a view with a border go with it: CSS draws them
    // inside the border, and the view's own element has none.
    let (mut shadows, mut inner_shadows) = (Vec::new(), Vec::new());
    if let Some(effects) = &s.effects {
        for b in &effects.box_shadows {
            let shadows = if b.inset && bordered {
                &mut inner_shadows
            } else {
                &mut shadows
            };
            shadows.push(format!(
                "{}{}px {}px {}px {}px {}",
                if b.inset { "inset " } else { "" },
                b.offset_x.0,
                b.offset_y.0,
                b.blur.0,
                b.spread.0,
                css_color(b.color)
            ));
        }
        if !effects.background_images.is_empty() {
            let images: Vec<String> = effects.background_images.iter().map(gradient).collect();
            let _ = write!(css, "background-image:{};", images.join(","));
        }
        if effects.background_clip_text {
            // `-webkit-` for WebKit, which still needs the prefix.
            css.push_str("background-clip:text;-webkit-background-clip:text;");
        }
        if !effects.filters.is_empty() {
            let _ = write!(css, "filter:{};", filters(&effects.filters));
        }
        if !effects.backdrop_filters.is_empty() {
            let f = filters(&effects.backdrop_filters);
            let _ = write!(css, "backdrop-filter:{f};-webkit-backdrop-filter:{f};");
        }
        if !effects.mask_images.is_empty() {
            let images: Vec<String> = effects.mask_images.iter().map(gradient).collect();
            let m = images.join(",");
            // `-webkit-mask-image` for WebKit, which still needs the prefix.
            let _ = write!(css, "mask-image:{m};-webkit-mask-image:{m};");
        }
        if let Some(clip) = &effects.clip_path {
            let _ = write!(css, "clip-path:{};", clip_path(clip));
        }
    }
    if !shadows.is_empty() {
        let _ = write!(css, "box-shadow:{};", shadows.join(","));
    }
    let o = s.transform_origin;
    if o.x != relative(0.5) || o.y != relative(0.5) {
        let _ = write!(css, "transform-origin:{} {};", origin(o.x), origin(o.y));
    }
    if s.backface_hidden {
        css.push_str("backface-visibility:hidden;");
    }
    let blend = kebab(&format!("{:?}", s.blend_mode));
    if blend != "normal" {
        let _ = write!(css, "mix-blend-mode:{blend};");
    }
    if s.outline.is_visible() {
        let _ = write!(
            css,
            "outline:{}px {} {};outline-offset:{}px;",
            s.outline.width.0,
            border_style(s.outline.style),
            css_color(s.outline.color),
            s.outline.offset.0
        );
    }
    if s.hidden {
        css.push_str("visibility:hidden;");
    }
    let cursor = s.cursor.name();
    if cursor != "auto" {
        let _ = write!(css, "cursor:{cursor};");
    }
    let border_transition = motion::transitions(s, &mut css);
    if s.additional_transitions.is_none()
        && let Some(t) = &s.transition
        && let Some([zeta, omega]) = t.spring.and_then(oscillator)
    {
        let _ = write!(css, "/*spring {zeta} {omega} {} {}*/", t.run_ms(), t.delay);
    }
    if let Some(a) = &s.animation {
        let name = match a.keyframes {
            Keyframes::Spin => "nsh-spin",
            Keyframes::Ping => "nsh-ping",
            Keyframes::Pulse => "nsh-pulse",
            Keyframes::Bounce => "nsh-bounce",
        };
        let iterations = a
            .iterations
            .map_or("infinite".to_owned(), |n| n.to_string());
        // Added to the view's own transform, as the native backends
        // apply keyframes after the style's transform.
        let _ = write!(
            css,
            "animation:{name} {}ms {} {}ms {iterations};animation-composition:add;",
            a.duration,
            bezier(a.easing),
            a.delay
        );
    }
    let b = &s.borders;
    let border = if bordered {
        let style = border_style(b.style);
        let sides = ["top", "right", "bottom", "left"];
        let mut out = String::new();
        for ((side, width), color) in sides.iter().zip(b.widths.to_array()).zip(b.colors) {
            let width = width.0;
            let _ = write!(
                out,
                "border-{side}-width:{width}px;border-{side}-style:{style};border-{side}-color:{};",
                css_color(color)
            );
        }
        out.push_str(&radius);
        if !inner_shadows.is_empty() {
            let _ = write!(out, "box-shadow:{};", inner_shadows.join(","));
        }
        out.push_str(&border_transition);
        Some(out)
    } else {
        None
    };
    (css, border)
}

/// A clip path in CSS. Each edge or coordinate is its points plus its
/// fraction of the box (`calc()` when it has both).
fn clip_path(clip: &ClipPath) -> String {
    let length = |o: Points, f: Percentage| match (o.0 != 0.0, f.0 != 0.0) {
        (true, true) => format!("calc({}px + {}%)", o.0, f.0 * 100.0),
        (false, true) => format!("{}%", f.0 * 100.0),
        _ => format!("{}px", o.0),
    };
    let clip = match clip {
        ClipPath::Inset(clip) => clip,
        ClipPath::Polygon {
            fill_rule, points, ..
        } => {
            let mut css = String::from(match fill_rule {
                FillRule::NonZero => "polygon(nonzero",
                FillRule::EvenOdd => "polygon(evenodd",
            });
            for (f, o) in points.iter() {
                let _ = write!(css, ",{} {}", length(o.x, f.x), length(o.y, f.y));
            }
            css.push(')');
            return css;
        }
        // `#[non_exhaustive]`: core has no other shape.
        _ => return "none".into(),
    };
    let (o, f, r) = (clip.offsets, clip.fractions, clip.radii);
    format!(
        "inset({} {} {} {} round {}px {}px {}px {}px)",
        length(o.top, f.top),
        length(o.right, f.right),
        length(o.bottom, f.bottom),
        length(o.left, f.left),
        r.top_left.0,
        r.top_right.0,
        r.bottom_right.0,
        r.bottom_left.0
    )
}

fn border_style(s: BorderStyle) -> &'static str {
    match s {
        BorderStyle::Solid => "solid",
        BorderStyle::Dashed => "dashed",
        BorderStyle::Dotted => "dotted",
    }
}

fn kind_name(kind: ViewKind) -> &'static str {
    match kind {
        ViewKind::View => "view",
        ViewKind::Text => "text",
        ViewKind::Image => "image",
        ViewKind::Scroll => "scroll",
        ViewKind::Input => "input",
        ViewKind::Stack => "stack",
        ViewKind::Screen => "screen",
        ViewKind::Modal => "modal",
        ViewKind::HeaderItem => "header",
        ViewKind::InputAccessory => "accessory",
        ViewKind::Canvas => "canvas",
        ViewKind::WebView => "web",
        ViewKind::Native => "native",
        ViewKind::Video => "video",
        ViewKind::PluginSurface => "plugin",
    }
}

fn image_uri(s: &Option<ImageSource>) -> Option<&str> {
    s.as_ref().map(|s| &*s.uri)
}

/// An image's `objectPosition` as CSS, empty for the center (the default).
fn object_position(p: ObjectPosition) -> String {
    if p == ObjectPosition::CENTER {
        String::new()
    } else {
        p.to_string()
    }
}

fn resize_mode(m: ResizeMode) -> &'static str {
    match m {
        ResizeMode::Cover => "cover",
        ResizeMode::Contain => "contain",
        ResizeMode::Stretch => "fill",
        // Centered at its natural size.
        ResizeMode::Center => "none",
        // The same, scaled down to fit when larger.
        ResizeMode::ScaleDown => "scale-down",
    }
}

/// The CSS of a run of `style`; `inherit_color`: without its color (and a
/// decoration color, which is the same), which the run takes from its text's
/// element, drawn in one color.
fn text_css(
    style: &nsh_core::ResolvedTextStyle,
    shadow: Option<&nsh_core::TextShadow>,
    inherit_color: bool,
) -> String {
    let mut css = format!("font:{};", css_font(style));
    // Hidden runs keep their place; the browser leaves them out of the
    // selection's copy and of the accessibility tree.
    if style.hidden {
        css.push_str("visibility:hidden;");
    }
    if !inherit_color {
        let _ = write!(css, "color:{};", css_color(style.color));
    }
    if style.letter_spacing.0 != 0.0 {
        let _ = write!(css, "letter-spacing:{}px;", style.letter_spacing.0);
    }
    let d = style.decoration;
    if !d.is_none() {
        let lines = match (d.underline, d.line_through) {
            (true, true) => "underline line-through",
            (true, false) => "underline",
            _ => "line-through",
        };
        let _ = write!(
            css,
            "text-decoration:{lines} {};",
            kebab(&format!("{:?}", style.decoration_style))
        );
        if let Some(c) = style.decoration_color.filter(|_| !inherit_color) {
            let _ = write!(css, "text-decoration-color:{};", css_color(c));
        }
        if let Some(t) = style.decoration_thickness.map(|t| t.0) {
            let _ = write!(css, "text-decoration-thickness:{t}px;");
        }
        if let Some(o) = style.underline_offset.map(|o| o.0) {
            let _ = write!(css, "text-underline-offset:{o}px;");
        }
    }
    if let Some(numeric) = font_variant_numeric(style.font_variant) {
        let _ = write!(css, "font-variant-numeric:{numeric};");
    }
    // The font shorthand resets both settings to normal, including on
    // inherited styles and when an existing run changes class.
    if style.font_feature_settings != Default::default() {
        let _ = write!(
            css,
            "font-feature-settings:{};",
            style.font_feature_settings.css()
        );
    }
    if style.font_variation_settings != Default::default() {
        let _ = write!(
            css,
            "font-variation-settings:{};",
            style.font_variation_settings.css()
        );
    }
    // An explicit reset also overrides smoothing inherited from the host page.
    css.push_str(match style.font_smoothing {
        Some(FontSmoothing::Auto) => "-webkit-font-smoothing:auto;-moz-osx-font-smoothing:auto;",
        Some(FontSmoothing::Antialiased) => {
            "-webkit-font-smoothing:antialiased;-moz-osx-font-smoothing:grayscale;"
        }
        _ => "",
    });
    if let Some(s) = shadow
        && !s.color.is_transparent()
    {
        let _ = write!(
            css,
            "text-shadow:{}px {}px {}px {};",
            s.offset_x.0,
            s.offset_y.0,
            s.radius.0,
            css_color(s.color)
        );
    }
    css
}

fn props_json(p: &ViewProps) -> String {
    let a = &p.accessibility;
    let mut s = String::from("{");
    let _ = write!(
        s,
        "\"pointerEvents\":{}",
        json_str(enum_name(&p.pointer_events))
    );
    let h = p.hit_slop;
    let _ = write!(
        s,
        ",\"hitSlop\":[{},{},{},{}]",
        h.top.0, h.right.0, h.bottom.0, h.left.0
    );
    if let Some(d) = p.long_press_delay {
        let _ = write!(s, ",\"longPressDelay\":{d}");
    }
    if let Some(a) = p.pan_activation {
        use nsh_core::element::PropEnum as _;
        let n = |v: Option<f32>| v.map_or("null".to_owned(), |v| v.to_string());
        let name = |v: Option<&'static str>| v.map_or("null".to_owned(), |v| format!("\"{v}\""));
        let _ = write!(
            s,
            ",\"panActivation\":[{},{},{},{},{},{}]",
            n(a.active_offset_x.map(|v| v.0)),
            n(a.active_offset_y.map(|v| v.0)),
            n(a.fail_offset_x.map(|v| v.0)),
            n(a.fail_offset_y.map(|v| v.0)),
            name(a.direction.map(|d| d.js_name())),
            name(a.edge.map(|e| e.js_name()))
        );
    }
    if let Some(l) = &a.label {
        let _ = write!(s, ",\"label\":{}", json_str(l));
    }
    // `aria-description`: the description, then the hint.
    if let Some(h) = a.help_text(None) {
        let _ = write!(s, ",\"hint\":{}", json_str(&h));
    }
    // The role's JS name, which is ARIA's (`columnheader`, `treeitem`).
    let _ = write!(s, ",\"role\":{}", json_str(enum_name(&a.role)));
    if let Some(o) = a.orientation {
        let _ = write!(s, ",\"orientation\":{}", json_str(enum_name(&o)));
    }
    if a.state.disabled {
        s.push_str(",\"disabled\":true");
    }
    if a.state.selected {
        s.push_str(",\"selected\":true");
    }
    if let Some(c) = a.state.checked {
        let _ = write!(s, ",\"checked\":{}", json_str(&kebab(&format!("{c:?}"))));
    }
    if a.state.busy {
        s.push_str(",\"busy\":true");
    }
    if let Some(e) = a.state.expanded {
        let _ = write!(s, ",\"expanded\":{e}");
    }
    if a.state.has_popup {
        s.push_str(",\"hasPopup\":true");
    }
    if a.state.invalid {
        s.push_str(",\"invalid\":true");
    }
    if let Some(p) = a.state.pressed {
        let _ = write!(s, ",\"pressed\":{}", json_str(&kebab(&format!("{p:?}"))));
    }
    if let Some(c) = a.state.current {
        let _ = write!(s, ",\"current\":{}", json_str(&kebab(&format!("{c:?}"))));
    }
    if let Some(l) = a.level {
        let _ = write!(s, ",\"level\":{l}");
    }
    // The views it names (`aria-activedescendant`, `aria-controls`,
    // `aria-describedby`).
    if let Some(id) = a.active_descendant {
        let _ = write!(s, ",\"activeDescendant\":{id}");
    }
    match a.controls.as_slice() {
        [] => {}
        [id] => {
            let _ = write!(s, ",\"controls\":{id}");
        }
        ids => {
            let _ = write!(s, ",\"controls\":[{}", ids[0]);
            for id in &ids[1..] {
                let _ = write!(s, ",{id}");
            }
            s.push(']');
        }
    }
    if let Some(id) = a.described_by {
        let _ = write!(s, ",\"describedBy\":{id}");
    }
    if let Some(v) = &a.value {
        let n = |v: Option<f32>| v.map_or("null".to_owned(), |v| v.to_string());
        let _ = write!(
            s,
            ",\"value\":[{},{},{},{}]",
            n(v.min),
            n(v.max),
            n(v.now),
            v.text.as_deref().map_or("null".to_owned(), json_str)
        );
    }
    if a.live_region != nsh_core::LiveRegion::None {
        let _ = write!(
            s,
            ",\"live\":{}",
            json_str(&kebab(&format!("{:?}", a.live_region)))
        );
    }
    if a.hidden {
        s.push_str(",\"hidden\":true");
    }
    // No element of its own: a view that takes presses is then no button
    // (`updateAria`), as on the other platforms.
    if a.accessible == Some(false) {
        s.push_str(",\"accessible\":false");
    }
    if let Some(t) = &p.test_id {
        let _ = write!(s, ",\"testID\":{}", json_str(t));
    }
    // An overlay placed against its anchor: `overlays: "viewport"` draws
    // it over the window (`syncFloats`).
    if p.overlay_anchor.is_some() {
        s.push_str(",\"anchored\":true");
    }
    // The HTML element the view is drawn as (`web={{ element }}`), and a
    // link's target (`Link`'s `href`).
    if let Some(tag) = p.web_element {
        let _ = write!(s, ",\"element\":{}", json_str(enum_name(&tag)));
    }
    if let Some(h) = &p.href {
        let _ = write!(s, ",\"href\":{}", json_str(h));
    }
    // A `ContextMenu`'s trigger: it takes the context menu of a link
    // inside it (`contextMenu`).
    if p.context_menu_trigger {
        s.push_str(",\"contextMenuTrigger\":true");
    }
    // Unset leaves it to the presses (`ViewProps::focus_stop`).
    if let Some(focusable) = p.focusable {
        let _ = write!(s, ",\"focusable\":{focusable}");
    }
    if p.selectable_view {
        s.push_str(",\"selectableView\":true");
    }
    // A wrapped line's later part: a copy joins it to the part before.
    if p.continues_text {
        s.push_str(",\"continuesText\":true");
    }
    // A shown overlay's place in the Tab order: after this view
    // (`overlayTab`).
    if let Some(after) = p.tab_after {
        let _ = write!(s, ",\"tabAfter\":{after}");
    }
    // A list in its parent's viewport: its cells are read in screen order.
    match p.screen_order {
        Some(nsh_core::geometry::Axis::Vertical) => s.push_str(",\"screenOrder\":\"vertical\""),
        Some(nsh_core::geometry::Axis::Horizontal) => s.push_str(",\"screenOrder\":\"horizontal\""),
        None => {}
    }
    s.push('}');
    s
}

fn input_json(c: &InputConfig) -> String {
    let mut s = String::from("{");
    let _ = write!(
        s,
        "\"placeholder\":{},\"secure\":{},\"keyboard\":{},\"returnKey\":{},\"multiline\":{},\"editable\":{},\"submit\":{},\"autoFocus\":{},\"autoCapitalize\":{},\"autoCorrect\":{},\"placeholderColor\":{}",
        json_str(&c.placeholder),
        c.secure,
        json_str(enum_name(&c.keyboard)),
        json_str(enum_name(&c.return_key)),
        c.multiline,
        c.editable,
        json_str(enum_name(&c.submit())),
        c.auto_focus,
        json_str(enum_name(&c.auto_capitalize)),
        c.auto_correct,
        c.placeholder_color.is_some(),
    );
    if let Some(m) = c.max_length {
        let _ = write!(s, ",\"maxLength\":{m}");
    }
    input::auto_complete(&mut s, c.auto_fill);
    if c.paste_behavior != nsh_core::PasteBehavior::Insert {
        s.push_str(",\"pasteInserts\":false");
    }
    if let Some(max) = c.paste_max_size {
        let _ = write!(s, ",\"pasteMaxSize\":{max}");
    }
    if !c.scrollbar_visible {
        s.push_str(",\"noIndicator\":true");
    }
    if c.report_scroll {
        s.push_str(",\"reportScroll\":true");
    }
    if c.select_text_on_focus {
        s.push_str(",\"selectTextOnFocus\":true");
    }
    // Its `::selection` takes `--nsh-selection` (`field_css`); without it
    // the browser's highlight stays.
    if c.selection_color.is_some() {
        s.push_str(",\"selectionColor\":true");
    }
    s.push('}');
    s
}

/// The CSS of a field's text: its style, alignment, line height, the
/// placeholder's color (`--ph`), the caret's and the selection's
/// (`--nsh-selection`).
fn field_css(c: &InputConfig) -> String {
    let mut css = text_css(&c.style, None, false);
    // `Left` and `Right` come already flipped for the node's direction;
    // `Auto` is the direction's start, as on the other platforms: right in
    // a right-to-left layout (`Justify`, never spread in a field, too). The
    // field's own direction follows the node's, not the page's, so a
    // left-to-right field in a right-to-left app types as written. The
    // placeholder takes both.
    css.push_str(match c.align {
        nsh_core::TextAlign::Center => "text-align:center;",
        nsh_core::TextAlign::Right => "text-align:right;",
        nsh_core::TextAlign::Left => "text-align:left;",
        nsh_core::TextAlign::Auto | nsh_core::TextAlign::Justify if c.rtl => "text-align:right;",
        nsh_core::TextAlign::Auto | nsh_core::TextAlign::Justify => "text-align:left;",
    });
    css.push_str(if c.rtl {
        "direction:rtl;"
    } else {
        "direction:ltr;"
    });
    if c.style.line_height.0 > 0.0 {
        let _ = write!(css, "line-height:{}px;", c.style.line_height.0);
    }
    if let Some(c) = c.placeholder_color {
        let _ = write!(css, "--ph:{};", css_color(c));
    }
    if let Some(c) = c.caret_color {
        let _ = write!(css, "caret-color:{};", css_color(c));
    }
    // As a text's: a translucent color as written, an opaque one a tint at
    // the other platforms' 30%.
    if let Some(c) = c.selection_color {
        let _ = write!(
            css,
            "--nsh-selection:{};",
            css_color(nsh_core::selection::highlight_color(
                c,
                nsh_core::geometry::percentage(0.3)
            ))
        );
    }
    if input::shows_nothing(c) {
        // Not a scroll container the user can scroll either: a textarea's
        // `overflow: auto` makes each sink (narrow, so its text overflows)
        // a composited scroller, three layers apiece in Chrome (nsh#6214). Hidden, the browser still scrolls it to keep the
        // caret in view for the input method.
        css.push_str("opacity:0;overflow:hidden;");
    }
    css
}

fn behavior_json(b: &ScrollBehavior) -> String {
    let offsets: Vec<String> = b.snap_offsets.iter().map(|o| o.0.to_string()).collect();
    format!(
        "{{\"paging\":{},\"snapInterval\":{},\"snapOffsets\":[{}],\"snapAlignment\":{},\"enabled\":{},\"bounces\":{},\"inset\":[{},{},{},{}],\"bar\":[{},{},{},{}],\"fade\":[{},{}],\"minZoom\":{},\"maxZoom\":{},\"bouncesZoom\":{},\"pinch\":{},\"centerContent\":{},\"refreshIndicator\":{}}}",
        b.paging,
        b.snap_interval.0,
        offsets.join(","),
        json_str(enum_name(&b.snap_alignment)),
        b.enabled,
        b.bounces,
        b.content_inset.top.0,
        b.content_inset.right.0,
        b.content_inset.bottom.0,
        b.content_inset.left.0,
        b.scrollbar_inset.top.0,
        b.scrollbar_inset.right.0,
        b.scrollbar_inset.bottom.0,
        b.scrollbar_inset.left.0,
        b.fading_edge.start.0,
        b.fading_edge.end.0,
        b.min_zoom,
        b.max_zoom,
        b.bounces_zoom,
        b.pinch,
        b.center_content,
        b.refresh_indicator
            .map_or("null".to_owned(), |h| format!("{{\"height\":{}}}", h.0))
    )
}

fn transition_json(t: &Option<LayoutTransition>) -> String {
    match t {
        None => "null".to_owned(),
        Some(t) => {
            // What the player goes on from when it interrupts one
            // (`nsh.js` `op_f`).
            let spring = match t.curve {
                LayoutCurve::Spring(spring) => oscillator(spring),
                LayoutCurve::FittedSpring { damping_ratio } if t.duration_ms > 0.0 => {
                    let spring = fitted_spring(damping_ratio);
                    // It settles in the duration instead of in its own time.
                    let faster = spring.settle_ms() / t.duration_ms;
                    oscillator(spring).map(|[zeta, omega]| [zeta, omega * faster])
                }
                _ => None,
            };
            // UIKit's curves, which CSS's keywords are.
            let easing = match t.curve {
                LayoutCurve::Linear => "linear".to_owned(),
                LayoutCurve::EaseIn => "ease-in".to_owned(),
                LayoutCurve::EaseOut => "ease-out".to_owned(),
                LayoutCurve::EaseInEaseOut | LayoutCurve::Keyboard => "ease-in-out".to_owned(),
                LayoutCurve::FittedSpring { damping_ratio } => spring_easing(damping_ratio),
                LayoutCurve::Bezier([x1, y1, x2, y2]) => {
                    format!("cubic-bezier({x1}, {y1}, {x2}, {y2})")
                }
                // It times itself: its progress over the time it settles in,
                // ending on its place.
                LayoutCurve::Spring(spring) => sampled_easing(|x| {
                    if x >= 1.0 {
                        1.0
                    } else {
                        spring.progress(x * spring.settle_ms())
                    }
                }),
            };
            format!(
                "{{\"duration\":{},\"delay\":{},\"easing\":{},\"property\":{},\"spring\":{}}}",
                t.run_ms(),
                t.delay_ms,
                json_str(&easing),
                json_str(&kebab(&format!("{:?}", t.property))),
                spring.map_or("null".to_owned(), |[zeta, omega]| format!(
                    "[{zeta},{omega}]"
                ))
            )
        }
    }
}

/// A spring of the damping ratio `damping` as a CSS easing, its stiffness
/// chosen so that it settles by the end, as UIKit's
/// `usingSpringWithDamping` fits a spring into the given duration (the
/// desktops' curve).
fn spring_easing(damping: f32) -> String {
    let spring = fitted_spring(damping);
    sampled_easing(|x| {
        if x >= 1.0 {
            1.0
        } else {
            spring.progress(x * spring.settle_ms())
        }
    })
}

/// The spring whose curve, over the time it settles in, is fitted into a
/// duration ([`spring_easing`]).
fn fitted_spring(damping: f32) -> Spring {
    Spring::from_stiffness(1.0).damping_ratio(damping.clamp(0.05, 1.0))
}

/// A physical spring's damping ratio and natural angular frequency (radians
/// per ms); `None` for one that never settles.
fn oscillator(spring: Spring) -> Option<[f32; 2]> {
    (spring.settle_ms() > 0.0).then(|| {
        [
            spring.damping / (2.0 * (spring.stiffness * spring.mass).sqrt()),
            (spring.stiffness / spring.mass).sqrt() / 1000.0,
        ]
    })
}

/// The last shader snapshot sent to each DOM view. A changed constant
/// needs neither another copy of the GLSL nor a replay of animated slots.
#[derive(Default)]
pub(crate) struct ShaderLayers(FxHashMap<u32, Arc<ShaderLayer>>);

impl ShaderLayers {
    /// Writes `["sh", id, word, bits, ...]` for changed constants. Returns
    /// false for a full mount, including layers awaiting the shader gate.
    pub(crate) fn update(&mut self, out: &mut Out, item: &MountItem) -> bool {
        let (id, layer) = match item {
            MountItem::Shader {
                id,
                layer: Some(layer),
            } => (*id, layer),
            MountItem::Shader { id, layer: None } | MountItem::Delete { id } => {
                self.0.remove(id);
                return false;
            }
            _ => return false,
        };
        if !crate::shader::available() {
            return false;
        }
        let Some(previous) = self.0.insert(id, layer.clone()) else {
            return false;
        };
        // Usually the core has released the previous snapshot. When
        // several batches flush at once they can still share it. Even
        // then the program and words stay shared; only nonempty lists
        // of animated slots and nodes need a copy. Use layer equality
        // to include every setting; a new revision needs a full mount too.
        let mut previous = Arc::unwrap_or_clone(previous);
        let words = std::mem::replace(&mut previous.uniforms, layer.uniforms.clone());
        if previous.source_revision != layer.source_revision
            || previous != **layer
            || words.len() != layer.uniforms.len()
            || words == layer.uniforms
        {
            return false;
        }
        out.item("sh").num(id);
        for (i, (&old, &new)) in words.iter().zip(layer.uniforms.iter()).enumerate() {
            if old != new {
                let _ = write!(out.s, ",{i},{new}");
            }
        }
        out.end();
        true
    }
}

/// Appends `item` (all but the animation items, which the caller keeps).
pub(crate) fn encode(out: &mut Out, item: &MountItem) {
    match item {
        MountItem::Create { id, kind } => {
            out.item("c").num(*id).str(kind_name(*kind)).end();
        }
        MountItem::TrackStates { id, states } => {
            out.item("ts").num(*id).num(*states).end();
        }
        MountItem::Insert {
            parent,
            child,
            before,
        } => {
            out.item("i").num(*parent).num(*child);
            match before {
                Some(b) => out.num(*b),
                None => out.raw("null"),
            };
            out.end();
        }
        MountItem::Remove { id } => out.item("r").num(*id).end(),
        MountItem::Delete { id } => {
            out.forget_view(*id);
            crate::gpu::forget(*id);
            out.item("d").num(*id).end();
        }
        MountItem::Frame { id, frame } => {
            out.item("f")
                .num(*id)
                .num(frame.origin.x.0)
                .num(frame.origin.y.0)
                .num(frame.size.width.0)
                .num(frame.size.height.0)
                .end();
        }
        MountItem::FrameFrom { id, from, by } => {
            out.item("ff").num(*id).num(*from).num(match by.side {
                None => 0,
                Some(nsh_core::geometry::Axis::Horizontal) => 1,
                Some(nsh_core::geometry::Axis::Vertical) => 2,
            });
            for rate in by.rates {
                out.num(rate);
            }
            out.end();
        }
        MountItem::FrameContent { id, resize, size } => {
            out.item("fc")
                .num(*id)
                .num(match resize {
                    nsh_core::SharedResize::Scale => 1,
                    _ => 0,
                })
                .num(size.width.0)
                .num(size.height.0)
                .end();
        }
        MountItem::ViewStyle { id, style } => {
            let (css, border) = view_css(style);
            let class = out.class(*id, Part::View, &css);
            let border = match &border {
                Some(border) => out.class(*id, Part::Border, border),
                None => out.no_class(*id, Part::Border),
            };
            out.item("s").num(*id).class_arg(class).class_arg(border);
            match style.tint_color {
                Some(c) => out.str(&css_color(c)),
                None => out.raw("null"),
            };
            if style.transform.is_identity() {
                out.raw("null");
            } else {
                out.str(css_transform(&style.transform, |_| None).trim_end());
            }
            // `borderCurve: "continuous"`: `nsh.js`'s `placeCorners` draws
            // them, by the frame too.
            if style.continuous_corners {
                let radii = style.corner_radius.to_array();
                let [a, b, c, d] = radii.map(|r| r.unwrap_or(style.border_radius).0);
                out.num(a).num(b).num(c).num(d);
            }
            out.end();
        }
        MountItem::Text {
            id,
            text,
            layout,
            content,
        } => {
            let layout = layout.downcast::<WebLayout>();
            // A text drawn in one color has it on its element and the runs
            // inherit it: a change of it is a change of the element's
            // `color`, which the browser transitions (`transition-colors`)
            // from the color on screen while the runs are made again.
            let color = text.uniform_color();
            // Defined before the item that uses them. A line box as tall
            // as the font: the baseline sits at the run's top plus its
            // ascent, where layout put it.
            let classes: Vec<Class> = layout.map_or_else(Vec::new, |layout| {
                layout
                    .styles
                    .iter()
                    .enumerate()
                    .map(|(i, s)| {
                        let css = format!(
                            "{}line-height:{}px;",
                            text_css(&s.style, text.shadow.as_ref(), color.is_some()),
                            s.ascent + s.descent
                        );
                        out.class(*id, Part::Text(i), &css)
                    })
                    .collect()
            });
            CLASSES.with(|c| c.borrow_mut().end_texts(*id, classes.len()));
            // A translucent `selectionColor` is drawn as written, as on the
            // other platforms; an opaque one is a tint, at their 30%.
            let selection = match text.selection_color {
                Some(c) => out.class(
                    *id,
                    Part::Selection,
                    &format!(
                        "--nsh-selection:{};",
                        css_color(nsh_core::selection::highlight_color(
                            c,
                            nsh_core::geometry::percentage(0.3)
                        ))
                    ),
                ),
                None => out.no_class(*id, Part::Selection),
            };
            out.item("t")
                .num(*id)
                .num(content.origin.x.0)
                .num(content.origin.y.0)
                .num(content.size.width.0)
                .num(content.size.height.0);
            let Some(layout) = layout else {
                out.raw("[]").raw("[]").end();
                return;
            };
            out.s.push_str(",[");
            for (i, run) in layout.runs.iter().enumerate() {
                if i > 0 {
                    out.s.push(',');
                }
                let _ = write!(out.s, "[{},{},", run.x, run.y);
                push_str(&mut out.s, &run.text);
                let _ = write!(out.s, ",{},", run.style);
                match run.start {
                    Some(start) => {
                        let _ = write!(out.s, "{start}");
                    }
                    None => out.s.push_str("null"),
                }
                // Its characters in links: `[from, to, link]`.
                if run.links.is_empty() {
                    out.s.push_str(",null");
                } else {
                    out.s.push_str(",[");
                    for (j, (from, to, link)) in run.links.iter().enumerate() {
                        if j > 0 {
                            out.s.push(',');
                        }
                        let _ = write!(out.s, "[{from},{to},{link}]");
                    }
                    out.s.push(']');
                }
                let spread = run.word_spacing > 0.0;
                let joined = run.join != 0;
                if !run.after.is_empty() {
                    out.s.push(',');
                    push_str(&mut out.s, &run.after);
                } else if run.line_height.is_some() || run.rtl || spread || joined {
                    out.s.push_str(",null");
                }
                // Its line's height, when not its own.
                if let Some(height) = run.line_height {
                    let _ = write!(out.s, ",{height}");
                } else if run.rtl || spread || joined {
                    out.s.push_str(",null");
                }
                // An odd resolved level shapes the whole run right to left,
                // including strong LTR characters under an override.
                if run.rtl || spread || joined {
                    let _ = write!(out.s, ",{}", run.rtl);
                }
                // What a justified line adds to each of its spaces.
                if spread {
                    let _ = write!(out.s, ",{}", run.word_spacing);
                } else if joined {
                    out.s.push_str(",null");
                }
                // Synthetic U+200D at run edges that join cursively across styles.
                if joined {
                    let _ = write!(out.s, ",{}", run.join);
                }
                out.s.push(']');
            }
            out.s.push_str("],[");
            for (i, class) in classes.into_iter().enumerate() {
                if i > 0 {
                    out.s.push(',');
                }
                out.push_class(class);
            }
            out.s.push(']');
            match text.selectable {
                Some(on) => out.bool(on),
                None => out.raw("null"),
            };
            out.class_arg(selection);
            match color {
                Some(c) => out.str(&css_color(c)),
                None => out.raw("null"),
            };
            // What attachments copy as, where the copy puts them among the
            // runs (which hold no attachments): hidden ones and ones cut off
            // copy as nothing.
            let copies: Vec<_> = text
                .copy_texts
                .iter()
                .filter(|copy| !text.hidden_at(copy.index))
                .filter_map(|copy| Some((copy, layout.attachment_place(copy.index)?)))
                .collect();
            let copies_sent = !copies.is_empty();
            // A text a line limit cut is named by all of it, as iOS and
            // macOS name theirs, not by the lines left (`op_t`).
            let label = layout.spoken_label(text);
            // One with inline views is named by the words around them, which
            // the page joins with theirs, and has them where they are read.
            let views = layout.inline_views(text);
            let label_sent = label.is_some() || !views.is_empty();
            if !layout.backgrounds.is_empty() || !text.links.is_empty() || copies_sent || label_sent
            {
                // Span backgrounds: `[x, y, width, height, radius, color]`.
                out.s.push_str(",[");
                for (i, b) in layout.backgrounds.iter().enumerate() {
                    if i > 0 {
                        out.s.push(',');
                    }
                    let _ = write!(
                        out.s,
                        "[{},{},{},{},{},",
                        b.x, b.y, b.width, b.height, b.radius
                    );
                    push_str(&mut out.s, &css_color(b.color));
                    out.s.push(']');
                }
                out.s.push(']');
            }
            if !text.links.is_empty() || copies_sent || label_sent {
                // Links, as runs name them: `[node, events, stop]` (`stop`
                // 1 for a stop of Tab, `TextLink::focus_stop`), and its
                // `href` after them when the link goes somewhere (drawn as
                // an `<a href>`).
                out.s.push_str(",[");
                for (i, link) in text.links.iter().enumerate() {
                    if i > 0 {
                        out.s.push(',');
                    }
                    let _ = write!(out.s, "[{},", link.node);
                    push_events(&mut out.s, link.events);
                    let _ = write!(out.s, ",{}", u8::from(link.focus_stop));
                    if let Some(href) = text.link_href(i) {
                        out.s.push(',');
                        push_str(&mut out.s, href);
                    }
                    out.s.push(']');
                }
                out.s.push(']');
            }
            if copies_sent || label_sent {
                // `[offset, text, run, before]` (plus attachment `slot` when
                // the text holds no runs, so multi-line attachment-only text
                // maps selected child elements back to UTF-16 offsets): the
                // copy text goes after that run's characters (before its
                // line's break), or before them (`before` 1).
                out.s.push_str(",[");
                for (i, (copy, (run, before))) in copies.iter().enumerate() {
                    if i > 0 {
                        out.s.push(',');
                    }
                    let _ = write!(out.s, "[{},", copy.index);
                    push_str(&mut out.s, &copy.text);
                    let _ = write!(out.s, ",{run},{}", u8::from(*before));
                    if layout.runs.is_empty()
                        && let Some(slot) =
                            text.attachments.iter().position(|a| a.index == copy.index)
                    {
                        let _ = write!(out.s, ",{slot}");
                    }
                    out.s.push(']');
                }
                out.s.push(']');
            }
            if !views.is_empty() {
                // The text before, between and after its inline views, then
                // the views: `[x, y, run, side]`, where each is in the text's
                // view (as its frame is) and among the runs (`RunSide`), or
                // null for one cut off.
                out.s.push_str(",[");
                let spoken = text.visible_text();
                let words = spoken.trim_end().split(nsh_core::ATTACHMENT_CHAR);
                for (i, words) in words.enumerate() {
                    if i > 0 {
                        out.s.push(',');
                    }
                    push_str(&mut out.s, words);
                }
                out.s.push_str("],[");
                for (i, view) in views.iter().enumerate() {
                    if i > 0 {
                        out.s.push(',');
                    }
                    let Some(v) = view else {
                        out.s.push_str("null");
                        continue;
                    };
                    let _ = write!(
                        out.s,
                        "[{},{},{},{}]",
                        content.origin.x.0 + v.x,
                        content.origin.y.0 + v.y,
                        v.run,
                        v.side as u8
                    );
                }
                out.s.push(']');
            } else if let Some(label) = &label {
                out.s.push(',');
                push_str(&mut out.s, label);
            }
            out.end();
        }
        MountItem::Events { id, events } => {
            out.item("e").num(*id);
            out.s.push(',');
            push_events(&mut out.s, *events);
            out.end();
        }
        MountItem::Image {
            id,
            source,
            resize_mode: mode,
            options,
        } => {
            out.item("img")
                .num(*id)
                .opt_str(image_uri(source))
                .str(resize_mode(*mode))
                .opt_str(image_uri(&options.placeholder))
                .num(options.blur_radius.0)
                .num(options.fade_ms.unwrap_or(0.0))
                // CSS's `object-position`; empty for the center.
                .str(&object_position(options.position))
                // `svg()`'s text color, for its `currentColor`.
                .opt_str(options.current_color.map(css_color).as_deref())
                // `imageRendering: "pixelated"`.
                .bool(options.rendering.is_pixelated())
                .end();
        }
        MountItem::ScrollConfig {
            id,
            horizontal,
            scrollbar_visible,
            replaced,
            mirrored,
            ..
        } => {
            out.item("sc")
                .num(*id)
                .bool(*horizontal)
                .bool(*scrollbar_visible)
                .bool(*mirrored)
                .bool(*replaced)
                .end();
        }
        MountItem::ScrollContent { id, size } => {
            out.item("scs")
                .num(*id)
                .num(size.width.0)
                .num(size.height.0)
                .end();
        }
        MountItem::ScrollBy { id, dx, dy } => {
            out.item("sb").num(*id).num(dx.0).num(dy.0).end();
        }
        MountItem::LayoutDirection { rtl } => out.item("dir").bool(*rtl).end(),
        MountItem::Appearance { appearance } => out.item("appearance").num(*appearance as u8).end(),
        MountItem::StickyCells { id, cells } => {
            out.item("sticky").num(*id);
            out.s.push_str(",[");
            for (i, c) in cells.iter().enumerate() {
                if i > 0 {
                    out.s.push(',');
                }
                if c.pinned {
                    let _ = write!(out.s, "[{},0,0,1]", c.cell);
                } else {
                    let end = if c.end.is_finite() { c.end.0 } else { 1e9 };
                    let _ = write!(out.s, "[{},{},{}]", c.cell, c.start.0, end);
                }
            }
            out.s.push(']');
            out.end();
        }
        MountItem::ScrollBehavior { id, behavior } => {
            out.item("sbh").num(*id).raw(&behavior_json(behavior)).end();
        }
        MountItem::Refreshing { id, refreshing } => {
            out.item("ref").num(*id).bool(*refreshing).end();
        }
        MountItem::Canvas { id, drawing } => {
            out.item("cv")
                .num(*id)
                .raw(&crate::canvas::encode(drawing))
                .end();
        }
        MountItem::ShaderTransition {
            id,
            duration,
            reverse,
        } => {
            out.item("sht")
                .num(*id)
                .num(duration.as_secs_f64() * 1000.0)
                .num(u8::from(*reverse))
                .end();
        }
        MountItem::ShaderInput { id } => {
            out.item("shi").num(*id).end();
        }
        MountItem::NavShader { id, shader } => {
            #[cfg(feature = "rust-parts")]
            crate::shader::note(item);
            let layer = shader.as_ref().map(|s| &*s.layer);
            let ms = shader
                .as_ref()
                .map_or(0.0, |s| s.duration.as_secs_f64() * 1000.0);
            out.item("shn")
                .num(*id)
                .raw(&crate::shader::encode_layer(layer))
                .num(ms)
                .end();
        }
        // A GPU view's renderer goes to the runtime `nsh-gpu` installs; the
        // page gives the view a canvas while one runs it (`crate::gpu`).
        MountItem::GpuView { id, source } => {
            let drawn = crate::gpu::set(*id, source.as_ref());
            out.item("gpu").num(*id).bool(drawn).end();
        }
        MountItem::Shader { id, layer } => {
            #[cfg(feature = "rust-parts")]
            crate::shader::note(item);
            out.item("sh")
                .num(*id)
                .raw(&crate::shader::encode_layer(layer.as_deref()))
                .end();
        }
        MountItem::Gestures { id, values } => {
            out.item("g")
                .num(*id)
                // The axes with a value (1: x, 2: y): the browser scrolls along the other.
                .num(u32::from(values.pan_x.is_some()) | (u32::from(values.pan_y.is_some()) << 1))
                .bool(values.pinch.is_some())
                .bool(values.rotation.is_some())
                .end();
        }
        MountItem::ViewProps { id, props } => {
            out.item("vp").num(*id).raw(&props_json(props)).end();
        }
        MountItem::AccessibilityLabel { id, label } => {
            out.item("al").num(*id).opt_str(label.as_deref()).end();
        }
        MountItem::LayoutAnimation(a) => {
            out.item("la")
                .raw(&transition_json(&a.create))
                .raw(&transition_json(&a.update))
                .raw(&transition_json(&a.delete))
                .end();
        }
        MountItem::Input { id, config } => {
            let class = out.class(*id, Part::Field, &field_css(config));
            out.item("in")
                .num(*id)
                .raw(&input_json(config))
                .class_arg(class)
                .end();
        }
        MountItem::InputValue { id, text, count } => {
            out.item("iv").num(*id).str(text).num(*count).end();
        }
        MountItem::InputContent { id, content } => {
            out.item("ic")
                .num(*id)
                .num(content.origin.x.0)
                .num(content.origin.y.0)
                .num(content.size.width.0)
                .num(content.size.height.0)
                .end();
        }
        MountItem::ScreenConfig { id, config } => {
            // NSH draws no header: the page's `header` view, placed by the
            // core, is all there is.
            out.item("scr")
                .num(*id)
                .num(config.header_height.0)
                .bool(config.prevent_back);
            match config.header_view {
                Some(n) => out.num(n),
                None => out.raw("null"),
            };
            out.str(match config.animation {
                ScreenAnimation::Default => "default",
                ScreenAnimation::Slide => "slide",
                // A page fades around its shared elements.
                ScreenAnimation::Fade | ScreenAnimation::Shared => "fade",
                ScreenAnimation::None => "none",
            })
            .bool(config.content_background)
            .end();
        }
        MountItem::ModalConfig { id, config } => {
            out.item("mc")
                .num(*id)
                .str(enum_name(&config.animation))
                .bool(config.close_on_escape)
                .bool(config.closing)
                .end();
        }
        MountItem::NativeProps { id, props } => match props {
            NativeProps::WebView(w) => {
                let (url, html, base) = match &w.source {
                    WebSource::Uri(u) => (Some(&**u), None, None),
                    WebSource::Html { html, base_url } => {
                        (None, Some(&**html), base_url.as_deref())
                    }
                    _ => (None, None, None),
                };
                out.item("web")
                    .num(*id)
                    .opt_str(url)
                    .opt_str(html)
                    .opt_str(base)
                    .opt_str(w.injected_js_before.as_deref())
                    .opt_str(w.injected_js.as_deref())
                    .bool(w.scrollable)
                    .bool(w.javascript_enabled)
                    .end();
            }
            NativeProps::Video(v) => {
                out.item("video")
                    .num(*id)
                    .opt_str(v.source.as_deref())
                    .opt_str(v.poster.as_deref())
                    .bool(v.paused)
                    .bool(v.muted)
                    .num(v.volume)
                    .num(v.rate)
                    .bool(v.repeat)
                    .str(resize_mode(v.resize_mode))
                    .bool(v.controls)
                    .num(v.progress_interval_ms)
                    .end();
            }
            NativeProps::PluginSurface(p) => {
                out.item("plugin")
                    .num(*id)
                    .opt_str(p.source.as_deref())
                    .opt_str(p.content_hash.as_deref());
                match p.limits.heap_mb {
                    Some(v) => out.num(v),
                    None => out.raw("null"),
                };
                match p.limits.stack_kb {
                    Some(v) => out.num(v),
                    None => out.raw("null"),
                };
                match p.limits.cpu_budget_ms {
                    Some(v) => out.num(v),
                    None => out.raw("null"),
                };
                out.end();
            }
        },
        MountItem::Command { id, command } => encode_command(out, *id, command),
        MountItem::Component { id, name } => out.item("comp").num(*id).str(name).end(),
        // `nsh.js` hands each to the component's `setProp`: `[name, value]`,
        // `[name]` for one removed.
        MountItem::ComponentProps { id, props } => {
            crate::gpu::set_props(*id, props);
            let props: Vec<serde_json::Value> = props
                .iter()
                .map(|(name, value)| match value {
                    Some(value) => serde_json::json!([name.as_ref(), value]),
                    None => serde_json::json!([name.as_ref()]),
                })
                .collect();
            out.item("cprops")
                .num(*id)
                .raw(&serde_json::Value::Array(props).to_string())
                .end();
        }
        // Browsers hit-test what overflows a box themselves; the keymap
        // stays in Rust (`nsh_key`). Web components take no slots (they
        // draw their own content).
        // A GPU view's animated props, by slot (`crate::gpu::set_animated`).
        MountItem::ComponentPropSlots { id, names } => crate::gpu::set_slots(*id, names),
        // Tab's order where `zIndex` changed the DOM's (`op_tord`, #6276).
        MountItem::TreeOrder(nodes) => {
            out.item("tord");
            out.s.push_str(",[");
            for (i, id) in nodes.iter().enumerate() {
                if i > 0 {
                    out.s.push(',');
                }
                let _ = write!(out.s, "{id}");
            }
            out.s.push(']');
            out.end();
        }
        MountItem::Keymap(_)
        | MountItem::ProjectStates { .. }
        | MountItem::Overflow { .. }
        | MountItem::AnimationBindings { .. }
        | MountItem::Animation(_) => {}
    }
}

fn encode_command(out: &mut Out, id: u32, command: &Command) {
    match command {
        // The page's `focus()` never scrolls a view into view
        // (`preventScroll`): in place, as the pointer's focus asks.
        Command::Focus | Command::FocusInPlace => out.item("cmd").num(id).str("focus").end(),
        Command::Blur => out.item("cmd").num(id).str("blur").end(),
        Command::SetPointerLock(locked) => {
            out.item("cmd")
                .num(id)
                .str("pointerLock")
                .bool(*locked)
                .end();
        }
        Command::ClearSelection => out.item("cmd").num(id).str("clearSelection").end(),
        Command::SelectAll => out.item("cmd").num(id).str("selectAll").end(),
        Command::ScrollTo { x, y, animated } => {
            out.item("cmd")
                .num(id)
                .str("scrollTo")
                .num(x.0)
                .num(y.0)
                .bool(*animated)
                .end();
        }
        Command::ScrollToEnd { animated } => {
            out.item("cmd")
                .num(id)
                .str("scrollToEnd")
                .bool(*animated)
                .end();
        }
        Command::SetSelection { start, end } => {
            out.item("cmd")
                .num(id)
                .str("setSelection")
                .num(*start)
                .num(*end)
                .end();
        }
        Command::SetSelectionAt(at) => {
            out.item("cmd")
                .num(id)
                .str("setSelectionAt")
                .num(at.x.0)
                .num(at.y.0)
                .end();
        }
        Command::InsertText(text) => {
            out.item("cmd").num(id).str("insertText").str(text).end();
        }
        Command::CommitComposition => {
            out.item("cmd").num(id).str("commitComposition").end();
        }
        Command::Dialog(d) => {
            out.item("cmd").num(id).str("dialog").num(d.id);
            out.opt_str(d.title.as_deref())
                .opt_str(d.message.as_deref());
            out.s.push_str(",[");
            for (i, b) in d.buttons.iter().enumerate() {
                if i > 0 {
                    out.s.push(',');
                }
                push_str(&mut out.s, &b.text);
            }
            out.s.push_str("],[");
            for (i, b) in d.buttons.iter().enumerate() {
                if i > 0 {
                    out.s.push(',');
                }
                push_str(&mut out.s, &kebab(&format!("{:?}", b.style)));
            }
            out.s.push(']');
            out.bool(d.cancelable).bool(d.sheet);
            // The text field: its text (null: none), placeholder, select
            // all and required.
            match d.input.as_ref().filter(|_| !d.sheet) {
                Some(input) => out
                    .str(&input.text)
                    .opt_str(input.placeholder.as_deref())
                    .bool(input.select_all)
                    .bool(input.required),
                None => out.raw("null"),
            };
            out.end();
        }
        Command::CloseDialog(dialog) => {
            out.item("cmd")
                .num(id)
                .str("closeDialog")
                .num(*dialog)
                .end();
        }
        Command::SetJsResponder { block } => {
            out.item("cmd")
                .num(id)
                .str("setResponder")
                .bool(*block)
                .end();
        }
        Command::ClearJsResponder => out.item("cmd").num(id).str("clearResponder").end(),
        Command::Reload => out.item("cmd").num(id).str("reload").end(),
        Command::GoBack => out.item("cmd").num(id).str("goBack").end(),
        Command::GoForward => out.item("cmd").num(id).str("goForward").end(),
        Command::PostMessage(m) => out.item("cmd").num(id).str("postMessage").str(m).end(),
        Command::PluginMessage(data) => {
            let json = serde_json::to_string(data).unwrap_or_else(|_| "null".into());
            out.item("cmd")
                .num(id)
                .str("pluginMessage")
                .raw(&json)
                .end();
        }
        Command::PluginBinary(bytes) => {
            let handle = crate::store_plugin_binary(bytes.clone());
            out.item("cmd")
                .num(id)
                .str("pluginBinary")
                .num(handle)
                .end();
        }
        Command::InjectJavaScript(s) => {
            out.item("cmd").num(id).str("injectJavaScript").str(s).end();
        }
        Command::Back => out.item("cmd").num(id).str("back").end(),
        Command::ExitApp => out.item("cmd").num(id).str("exitApp").end(),
        Command::SetAppUrl(url) => out.item("cmd").num(id).str("setAppUrl").str(url).end(),
        Command::PushAppUrl(url) => out.item("cmd").num(id).str("pushAppUrl").str(url).end(),
        Command::Announce(text) => out.item("cmd").num(id).str("announce").str(text).end(),
        Command::AccessibilityFocus => out.item("cmd").num(id).str("a11yFocus").end(),
        Command::Seek(t) => out.item("cmd").num(id).str("seek").num(*t).end(),
        Command::CaptureFrame { request, time } => {
            out.item("cmd").num(id).str("captureFrame").str(request);
            match time {
                Some(t) => out.num(*t),
                None => out.raw("null"),
            };
            out.end();
        }
        Command::ZoomTo {
            scale,
            center,
            animated,
        } => {
            out.item("cmd").num(id).str("zoomTo").num(*scale);
            match center {
                Some(c) => out.num(c.x.0).num(c.y.0),
                None => out.raw("null").raw("null"),
            };
            out.bool(*animated).end();
        }
        Command::SetClipboard(text) => out.item("cmd").num(id).str("setClipboard").str(text).end(),
        Command::SetClipboardItem(item) => {
            out.item("cmd")
                .num(id)
                .str("setClipboardItem")
                .str(&item.text);
            match &item.html {
                Some(html) => out.str(html),
                None => out.raw("null"),
            };
            out.end();
        }
        Command::Notification(command) => {
            use nsh_core::notifications::NotificationCommand as N;
            match command {
                N::Permission { id: request, ask } => out
                    .item("cmd")
                    .num(id)
                    .str("notificationPermission")
                    .num(*request)
                    .bool(*ask)
                    .end(),
                N::Show {
                    id: request,
                    notification,
                } => out
                    .item("cmd")
                    .num(id)
                    .str("showNotification")
                    .num(*request)
                    .str(&notification.id)
                    .str(&notification.title)
                    .str(&notification.body)
                    .bool(notification.silent)
                    .opt_str(image_uri(&notification.icon))
                    .end(),
                N::Close(name) => out
                    .item("cmd")
                    .num(id)
                    .str("closeNotification")
                    .str(name)
                    .end(),
                // The page's own: a browser gives a page none an earlier
                // load showed.
                N::CloseAll => out.item("cmd").num(id).str("closeAllNotifications").end(),
                N::SetBadge(count) => out.item("cmd").num(id).str("setBadge").num(*count).end(),
                // Presses are reported as they come: a browser starts no
                // page from one.
                _ => {}
            }
        }
        Command::Audio(command) => crate::encode_audio_command(out, id, command),
        Command::MediaSession(command) => crate::encode_media_session_command(out, id, command),
        Command::OpenUrl { id: request, url } => out
            .item("cmd")
            .num(id)
            .str("openUrl")
            .num(*request)
            .str(url)
            .end(),
        Command::PickScreenColor { id: request } => out
            .item("cmd")
            .num(id)
            .str("pickScreenColor")
            .num(*request)
            .end(),
        Command::ReadClipboard {
            id: request,
            has_only,
        } => {
            out.item("cmd")
                .num(id)
                .str("readClipboard")
                .num(*request)
                .bool(*has_only)
                .end();
        }
        Command::SetClipboardImage(uri) => out
            .item("cmd")
            .num(id)
            .str("setClipboardImage")
            .str(uri)
            .end(),
        Command::ReadClipboardImage {
            id: request,
            has_only,
        } => {
            out.item("cmd")
                .num(id)
                .str("readClipboardImage")
                .num(*request)
                .bool(*has_only)
                .end();
        }
        Command::ReadClipboardFiles { id: request } => {
            out.item("cmd")
                .num(id)
                .str("readClipboardFiles")
                .num(*request)
                .end();
        }
        // `nsh.js` `pickImages`: the request, the limit, the longest side
        // (0: any), the quality (-1: none), whether the stored format is
        // asked for.
        Command::PickImages {
            id: request,
            request: asked,
        } => {
            out.item("cmd")
                .num(id)
                .str("pickImages")
                .num(*request)
                .num(asked.limit)
                .num(asked.max_dimension.map_or(0, |d| d.0.max(1)))
                .num(asked.quality.map_or(-1.0, |q| q.0))
                .bool(asked.format == nsh_core::picker::PickFormat::Current)
                .end();
        }
        // `nsh.js` `pickFiles`: the request, the limit, the extensions
        // offered as an input's `accept` (empty: any file), the largest file
        // read (a larger one answers with its name and size only).
        Command::PickFiles {
            id: request,
            request: asked,
        } => {
            let accept = nsh_core::file_dialog::extensions(&asked.filters)
                .iter()
                .map(|extension| format!(".{extension}"))
                .collect::<Vec<_>>()
                .join(",");
            out.item("cmd")
                .num(id)
                .str("pickFiles")
                .num(*request)
                .num(asked.limit)
                .str(&accept)
                .num(asked.size_limit() as f64)
                .end();
        }
        // The id is written whole (`num` rounds); the page answers with
        // `onHost` `{ type: "reply" }` (`nsh.js` `hostCall`).
        Command::HostCall {
            id: request,
            name,
            args,
        } => {
            out.item("cmd")
                .num(id)
                .str("hostCall")
                .raw(&request.to_string())
                .str(name)
                .raw(&args.to_string())
                .end();
        }
        // `nsh.js` hands it to the component's `command`.
        Command::Native { name, args } => {
            out.item("cmd")
                .num(id)
                .str("native")
                .str(name)
                .raw(&args.to_string())
                .end();
        }
        // `nsh.js` `hostPost`: nothing comes back.
        Command::HostPost { name, args } => {
            out.item("cmd")
                .num(id)
                .str("hostPost")
                .str(name)
                .raw(&args.to_string())
                .end();
        }
        Command::ImageInfo { id: request, uri } => {
            out.item("cmd")
                .num(id)
                .str("imageInfo")
                .num(*request)
                .str(uri)
                .end();
        }
        // `nsh.js` `renderCanvas`: the request, the drawing as an on-screen
        // canvas's (`cv`), the image's size in pixels, pixels per point and
        // the MIME type; the page answers with `nsh_canvas_image`.
        Command::RenderCanvas {
            id: request,
            drawing,
            width,
            height,
            scale,
            format,
        } => {
            out.item("cmd")
                .num(id)
                .str("renderCanvas")
                .num(*request)
                .raw(&crate::canvas::encode(drawing))
                .num(*width)
                .num(*height)
                .raw(&serde_json::Value::from(*scale).to_string())
                .str(format.mime())
                .end();
        }
        // A browser's bars are the browser's; the browser's own developer
        // tools measure the page.
        Command::StatusBar(_) | Command::PerfMonitor(_) | Command::PerfMonitorMode(_) => {}
        // The app's design tokens, for the platform's own controls (Linux's
        // menus, iOS's and Android's alerts). The page has none that take
        // them: the app's views already have them resolved in the core, and
        // the runtime's dialogs and menus keep the page's own look. Nothing
        // here is left to change, so this is no unsupported call.
        Command::Tokens(_) => {}
        // The main window's title is the page's title (`nsh.js` writes it
        // where the app is the page); the rest of a window is the browser's.
        Command::Desktop(desktop) => match (id == nsh_core::ROOT_ID, &**desktop) {
            (true, nsh_core::desktop::DesktopCommand::SetAttributes(attributes)) => {
                if let Some(title) = &attributes.title {
                    out.item("cmd").num(id).str("setTitle").str(title).end();
                }
            }
            // While the app listens to quit requests, leaving the page asks
            // the app first (`nsh.js` `deliverQuitRequest`).
            (_, nsh_core::desktop::DesktopCommand::SetQuitOnRequest(quit)) => {
                out.item("cmd")
                    .num(id)
                    .str("quitOnRequest")
                    .bool(*quit)
                    .end();
            }
            // The app's answer to the user leaving the page, while the page
            // asks it.
            (true, nsh_core::desktop::DesktopCommand::Quit) => {
                out.item("cmd").num(id).str("quit").end();
            }
            _ => nsh_core::platform::warn_unsupported("web", desktop),
        },
        other => nsh_core::platform::warn_unsupported("web", other),
    }
}

/// A media-session command as `mediaSession*` items for `nsh.js`.
pub(crate) fn encode_media_session(
    out: &mut Out,
    id: u32,
    command: &nsh_core::media_session::MediaSessionCommand,
) {
    use nsh_core::media_session::MediaSessionCommand as M;
    match command {
        M::SetMetadata(None) => {
            out.item("cmd")
                .num(id)
                .str("mediaSessionMetadata")
                .raw("null")
                .end();
        }
        M::SetMetadata(Some(meta)) => {
            out.item("cmd")
                .num(id)
                .str("mediaSessionMetadata")
                .str(&meta.title);
            match &meta.artist {
                Some(artist) => out.str(artist),
                None => out.raw("null"),
            };
            match &meta.album {
                Some(album) => out.str(album),
                None => out.raw("null"),
            };
            out.end();
        }
        M::SetPlaybackState(state) => {
            out.item("cmd")
                .num(id)
                .str("mediaSessionPlaybackState")
                .str(state.as_str())
                .end();
        }
        M::SetActions(actions) => {
            out.item("cmd")
                .num(id)
                .str("mediaSessionActions")
                .bool(actions.play)
                .bool(actions.pause)
                .bool(actions.stop)
                .end();
        }
        _ => {}
    }
}

/// An audio command as `audio*` / `player*` items for `nsh.js` (durations in
/// seconds). `Load`'s bytes cross as base64: only `data:` sources have
/// them, and every other source is fetched by the page (`LoadUrl`).
pub(crate) fn encode_audio(out: &mut Out, id: u32, command: &nsh_core::audio::AudioCommand) {
    use nsh_core::audio::AudioCommand as A;
    let cmd = |out: &mut Out, name: &str| {
        out.item("cmd").num(id).str(name);
    };
    match command {
        A::Load {
            id: sound,
            bytes,
            hint,
            max_duration,
        } => {
            cmd(out, "audioLoad");
            out.num(*sound)
                .str(&base64(bytes.bytes()))
                .str(hint)
                .num(max_duration.as_secs_f64())
                .end();
        }
        A::LoadUrl {
            id: sound,
            url,
            max_bytes,
            max_duration,
        } => {
            cmd(out, "audioLoadUrl");
            out.num(*sound)
                .str(url)
                .num(*max_bytes as f64)
                .num(max_duration.as_secs_f64())
                .end();
        }
        A::Play {
            id: sound,
            volume,
            rate,
        } => {
            cmd(out, "audioPlay");
            out.num(*sound).num(*volume).num(*rate).end();
        }
        A::Stop { id: sound } => {
            cmd(out, "audioStop");
            out.num(*sound).end();
        }
        A::Unload { id: sound } => {
            cmd(out, "audioUnload");
            out.num(*sound).end();
        }
        A::Open {
            id: player,
            src,
            settings,
        } => {
            cmd(out, "playerOpen");
            out.num(*player)
                .str(src)
                .num(settings.volume)
                .num(settings.rate)
                .bool(settings.looped)
                .end();
        }
        A::Preload { id: player } => {
            cmd(out, "playerPreload");
            out.num(*player).end();
        }
        A::Resume { id: player } => {
            cmd(out, "playerResume");
            out.num(*player).end();
        }
        A::Pause { id: player } => {
            cmd(out, "playerPause");
            out.num(*player).end();
        }
        A::Seek {
            id: player,
            position,
        } => {
            cmd(out, "playerSeek");
            out.num(*player).num(position.as_secs_f64()).end();
        }
        A::Set {
            id: player,
            settings,
        } => {
            cmd(out, "playerSet");
            out.num(*player)
                .num(settings.volume)
                .num(settings.rate)
                .bool(settings.looped)
                .end();
        }
        A::Close { id: player } => {
            cmd(out, "playerClose");
            out.num(*player).end();
        }
        // Commands added later: a page that does not know them plays nothing.
        _ => {}
    }
}

/// `bytes` as standard base64 (no dependency for a `data:` sound's bytes).
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        s.push(ALPHABET[(n >> 18) as usize & 63] as char);
        s.push(ALPHABET[(n >> 12) as usize & 63] as char);
        s.push(if chunk.len() > 1 {
            ALPHABET[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        s.push(if chunk.len() > 2 {
            ALPHABET[n as usize & 63] as char
        } else {
            '='
        });
    }
    s
}

#[cfg(test)]
mod tests {
    use nsh_core::{
        TransformKind, Transition,
        desktop::{DesktopCommand, WindowAttributes, WindowRequest},
    };

    use super::*;

    /// The player goes on at a spring's speed from these numbers
    /// (`nsh.js` `springAt`), so they must give the curve it is sent.
    #[test]
    fn a_spring_says_its_damping_ratio_and_frequency() {
        let physical = Spring::from_stiffness(400.0).damping_ratio(0.5);
        let layout = |curve| transition_json(&Some(LayoutTransition::new(curve, 300.0)));
        assert!(layout(LayoutCurve::Spring(physical)).ends_with(",\"spring\":[0.5,0.02]}"));
        assert!(layout(LayoutCurve::EaseIn).ends_with(",\"spring\":null}"));
        // Fitted into 300 ms, the curve is the spring's own over the time it
        // settles in, also just under critical damping, where that is longer.
        for damping_ratio in [0.5, 0.98, 1.0] {
            let fitted = layout(LayoutCurve::FittedSpring { damping_ratio });
            let omega: f32 = fitted
                .strip_suffix("]}")
                .and_then(|json| json.rsplit(',').next()?.parse().ok())
                .unwrap_or_else(|| panic!("{fitted}"));
            let own = Spring::from_stiffness(1.0).damping_ratio(damping_ratio);
            let settles = own.settle_ms() / 1000.0;
            assert!((omega * 300.0 - settles).abs() < 1e-4 * settles, "{fitted}");
        }

        let mut transition = Transition::default();
        transition.spring = Some(physical);
        let mut style = ViewStyle {
            transition: Some(transition),
            ..ViewStyle::default()
        };
        let ms = physical.settle_ms();
        assert!(
            view_css(&style)
                .0
                .contains(&format!("/*spring 0.5 0.02 {ms} 0*/"))
        );
        style.transition = Some(Transition::default());
        assert!(!view_css(&style).0.contains("spring"));
    }

    #[test]
    fn gestures_name_the_axes_with_a_value() {
        use nsh_core::GestureValues;

        for (pan_x, pan_y, axes) in [
            (None, None, 0),
            (Some(7), None, 1),
            (None, Some(8), 2),
            (Some(7), Some(8), 3),
        ] {
            let mut out = Out::new();
            encode(
                &mut out,
                &MountItem::Gestures {
                    id: 5,
                    values: GestureValues {
                        pan_x,
                        pan_y,
                        ..GestureValues::default()
                    },
                },
            );
            assert_eq!(out.finish(), format!("[[\"g\",5,{axes},false,false]]"));
        }
    }

    #[cfg(feature = "shader")]
    #[test]
    fn shader_uniform_updates_send_one_patch_until_the_layer_changes() {
        use nsh_core::shader::{
            Shader,
            UniformValue::{Animated, Number},
        };

        crate::shader::nsh_feature_shader();
        let shader = Shader::compile(
            "struct Uniforms { x: f32, y: f32, z: f32 }\n\
             fn shade(uv: vec2f) -> vec4f { return vec4f(uniforms.x, uniforms.y, uniforms.z, 1.0); }",
        ).unwrap();
        let fill = |revision, x, y, z| {
            let mut layer = ShaderLayer::new(
                shader.clone(),
                &[
                    ("x".into(), Number(x)),
                    ("y".into(), y),
                    ("z".into(), Number(z)),
                ],
                &mut Vec::new(),
            );
            layer.source_revision = revision;
            MountItem::Shader {
                id: 2,
                layer: Some(Arc::new(layer)),
            }
        };
        let mut layers = ShaderLayers::default();
        let mut out = Out::new();
        let first = fill(1, 0.0, Animated(7), 0.0);
        assert!(!layers.update(&mut out, &first));
        // The first batch may still hold the previous layer.
        assert!(layers.update(&mut out, &fill(1, 1.0, Animated(7), -0.0)));
        assert_eq!(out.finish(), r#"[["sh",2,0,1065353216,2,2147483648]]"#);
        let mut out = Out::new();
        // An identical snapshot is a forced remount, not an empty patch.
        assert!(!layers.update(&mut out, &fill(1, 1.0, Animated(7), -0.0)));
        assert!(!layers.update(&mut out, &fill(1, 2.0, Animated(8), 0.0)));
        assert!(!layers.update(&mut out, &fill(1, 3.0, Number(1.0), 0.0)));
        assert!(!layers.update(&mut out, &fill(2, 4.0, Number(1.0), 0.0)));
        for (clear, x) in [
            (MountItem::Shader { id: 2, layer: None }, 5.0),
            (MountItem::Delete { id: 2 }, 6.0),
        ] {
            assert!(!layers.update(&mut out, &clear));
            assert!(!layers.update(&mut out, &fill(2, x, Number(1.0), 0.0)));
        }
        assert!(out.is_empty());
    }

    #[test]
    fn background_clip_text_clips_to_glyphs() {
        let mut style = nsh_core::Style::default();
        style
            .set(
                "backgroundImage",
                nsh_core::StyleValue::Str("linear-gradient(to right, red, blue)"),
            )
            .unwrap();
        assert!(!view_css(&style.view).0.contains("background-clip"));
        style
            .set("backgroundClip", nsh_core::StyleValue::Str("text"))
            .unwrap();
        let (css, _) = view_css(&style.view);
        assert!(
            css.contains("background-clip:text;-webkit-background-clip:text;"),
            "{css}"
        );
    }

    #[test]
    fn font_features_follow_the_font_and_variant() {
        let mut style = nsh_core::ResolvedTextStyle::default();
        style.font_variant = nsh_core::FontVariant(nsh_core::FontVariant::TABULAR_NUMS);
        style.font_feature_settings =
            nsh_core::FontFeatureSettings::parse("\"tnum\" off, \"ss01\" 2").unwrap();
        let css = text_css(&style, None, false);
        assert!(css.contains(
            "font-variant-numeric:tabular-nums;font-feature-settings:\"ss01\" 2, \"tnum\" 0;"
        ));
        style.font_feature_settings = Default::default();
        // The shorthand resets the features; normal doesn't need a separate
        // property in every run's class.
        assert!(!text_css(&style, None, false).contains("font-feature-settings:"));
        style.font_variant = nsh_core::FontVariant(nsh_core::FontVariant::SMALL_CAPS);
        style.font_feature_settings = nsh_core::FontFeatureSettings::new(&[(*b"smcp", 0)]).unwrap();
        let css = text_css(&style, None, false);
        assert!(!css.contains("small-caps"));
        assert!(css.contains("font-feature-settings:\"smcp\" 0;"));
    }

    #[test]
    fn font_variations_follow_the_font() {
        let mut style = nsh_core::ResolvedTextStyle::default();
        assert!(!text_css(&style, None, false).contains("font-variation-settings:"));
        style.font_variation_settings =
            nsh_core::FontVariationSettings::parse("'wdth' 75, 'GRAD' 150").unwrap();
        assert!(
            text_css(&style, None, false)
                .contains("font-variation-settings:\"GRAD\" 150, \"wdth\" 75;")
        );
    }

    /// An editor's text sink (a field that shows nothing) is no scroller
    /// the user can scroll: a textarea's own `overflow: auto` made each one
    /// three composited layers in Chrome (nsh#6214). A field that shows its
    /// text keeps the browser's overflow, so a TextArea still scrolls.
    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn a_text_sink_does_not_scroll_by_itself() {
        let mut config = InputConfig::default();
        config.multiline = true;
        assert!(!field_css(&config).contains("overflow"));
        config.caret_hidden = true;
        config.style.color = Color(0);
        let css = field_css(&config);
        assert!(css.contains("opacity:0;overflow:hidden;"), "{css}");
    }

    /// A field's `selectionColor` is its `::selection`'s background, by
    /// the rule every platform draws a selection with: a translucent color
    /// as written, an opaque one at 30%. Without one the browser's stays.
    #[test]
    fn an_input_selection_color_is_its_selection_background() {
        let mut config = InputConfig::default();
        assert!(!field_css(&config).contains("--nsh-selection"));
        assert!(!input_json(&config).contains("selectionColor"));
        config.selection_color = Some(Color(0x2563_eb33));
        assert!(
            field_css(&config).contains("--nsh-selection:rgba(37,99,235,0.200);"),
            "{}",
            field_css(&config)
        );
        assert!(input_json(&config).contains("\"selectionColor\":true"));
        config.selection_color = Some(Color(0x2563_ebff));
        assert!(
            field_css(&config).contains("--nsh-selection:rgba(37,99,235,0.302);"),
            "{}",
            field_css(&config)
        );
    }

    /// A field without an alignment starts at the writing direction's
    /// start: right in a right-to-left layout, as GTK's `xalign` and the
    /// Apple platforms' natural alignment do; explicit sides stay.
    #[test]
    fn an_input_auto_alignment_follows_rtl() {
        use nsh_core::TextAlign;
        let css = |align, rtl| {
            field_css(&InputConfig {
                align,
                rtl,
                ..Default::default()
            })
        };
        assert!(css(TextAlign::Auto, false).contains("text-align:left;"));
        assert!(css(TextAlign::Auto, false).contains("text-align:left;direction:ltr;"));
        assert!(css(TextAlign::Auto, true).contains("text-align:right;direction:rtl;"));
        assert!(css(TextAlign::Justify, true).contains("text-align:right;"));
        assert!(css(TextAlign::Justify, false).contains("text-align:left;"));
        // Explicit sides arrive already flipped for the node's direction.
        assert!(css(TextAlign::Left, true).contains("text-align:left;"));
        assert!(css(TextAlign::Right, false).contains("text-align:right;"));
        assert!(css(TextAlign::Center, true).contains("text-align:center;"));
    }

    #[test]
    fn a_runs_font_smoothing_is_css_webkit_font_smoothing() {
        let css = |font_smoothing| {
            text_css(
                &nsh_core::ResolvedTextStyle {
                    font_smoothing,
                    ..Default::default()
                },
                None,
                false,
            )
        };
        assert!(
            css(Some(FontSmoothing::Antialiased))
                .contains("-webkit-font-smoothing:antialiased;-moz-osx-font-smoothing:grayscale;")
        );
        assert!(
            css(Some(FontSmoothing::Auto))
                .contains("-webkit-font-smoothing:auto;-moz-osx-font-smoothing:auto;")
        );
        assert!(!css(None).contains("font-smoothing"));
        assert_eq!(
            text_css(&nsh_core::ResolvedTextStyle::default(), None, false),
            css(None),
        );
    }

    #[test]
    fn inset_shadows_go_with_the_border_that_goes_around_them() {
        let mut style = nsh_core::Style::default();
        let shadow = "inset 0 0 0 4px #ff0000, 1px 2px 3px #0000ff";
        style
            .set("boxShadow", nsh_core::StyleValue::Str(shadow))
            .unwrap();
        style
            .set(
                "transitionProperty",
                nsh_core::StyleValue::Str("box-shadow"),
            )
            .unwrap();
        // No border: the view's element draws both.
        let (css, border) = view_css(&style.view);
        assert!(css.contains("box-shadow:inset 0px 0px 0px 4px "), "{css}");
        assert_eq!(css.matches("px 3px 0px ").count(), 1, "{css}");
        assert_eq!(border, None);
        style
            .set("borderWidth", nsh_core::StyleValue::Number(5.0))
            .unwrap();
        let (css, border) = view_css(&style.view);
        let border = border.expect("a border");
        assert!(css.contains("box-shadow:1px 2px 3px 0px "), "{css}");
        assert!(!css.contains("inset"), "{css}");
        assert!(
            border.contains("box-shadow:inset 0px 0px 0px 4px "),
            "{border}"
        );
        assert_eq!(border.matches("inset").count(), 1, "{border}");
        assert!(
            border.contains("transition-property:box-shadow;"),
            "{border}"
        );
    }

    #[test]
    fn a_clip_path_is_css_clip_path_and_transitions_by_name() {
        let mut style = nsh_core::Style::default();
        style
            .set(
                "clipPath",
                nsh_core::StyleValue::Str("inset(0 8px 100% 50% round 12px 0 4px 2px)"),
            )
            .unwrap();
        style
            .set("transitionProperty", nsh_core::StyleValue::Str("clip-path"))
            .unwrap();
        let (css, _) = view_css(&style.view);
        assert!(
            css.contains("clip-path:inset(0px 8px 100% 50% round 12px 0px 4px 2px);"),
            "{css}"
        );
        assert!(css.contains("transition-property:clip-path;"), "{css}");
        // Between a length and a percentage, an edge is both: `calc()`.
        let half = nsh_core::ClipInset::new()
            .bottom(nsh_core::geometry::percentage(1.0))
            .lerp(&nsh_core::ClipInset::new().bottom(Points(10.0)), 0.5);
        assert_eq!(
            clip_path(&half.into()),
            "inset(0px 0px calc(5px + 50%) 0px round 0px 0px 0px 0px)"
        );
        style
            .set(
                "clipPath",
                nsh_core::StyleValue::Str("polygon(evenodd, 0 0, calc(100% - 16px) 0, 100% 50%)"),
            )
            .unwrap();
        let (css, _) = view_css(&style.view);
        assert!(
            css.contains("clip-path:polygon(evenodd,0px 0px,calc(-16px + 100%) 0px,100% 50%);"),
            "{css}"
        );
        // `none` writes nothing.
        style
            .set("clipPath", nsh_core::StyleValue::Str("none"))
            .unwrap();
        assert!(!view_css(&style.view).0.contains("clip-path:"));
    }

    #[test]
    fn a_shown_overlays_place_in_the_tab_order_reaches_the_player() {
        let mut props = ViewProps::default();
        assert!(!props_json(&props).contains("tabAfter"));
        props.tab_after = Some(6);
        assert!(props_json(&props).contains(r#","tabAfter":6"#));
    }

    #[test]
    fn a_view_that_is_no_element_tells_the_player() {
        let mut props = ViewProps::default();
        assert!(!props_json(&props).contains("accessible"));
        props.accessibility.accessible = Some(true);
        assert!(!props_json(&props).contains("accessible"));
        props.accessibility.accessible = Some(false);
        assert!(props_json(&props).contains(r#","accessible":false"#));
    }

    #[test]
    fn a_context_menus_trigger_mark_reaches_the_player() {
        let mut props = ViewProps::default();
        assert!(!props_json(&props).contains("contextMenuTrigger"));
        props.context_menu_trigger = true;
        assert!(props_json(&props).contains(r#","contextMenuTrigger":true"#));
    }

    #[test]
    fn a_filter_blur_transitions_by_name() {
        let mut style = nsh_core::Style::default();
        style
            .set("filter", nsh_core::StyleValue::Str("blur(12px)"))
            .unwrap();
        style
            .set("transitionProperty", nsh_core::StyleValue::Str("filter"))
            .unwrap();
        let (css, _) = view_css(&style.view);
        assert!(css.contains("filter:blur(12px);"), "{css}");
        assert!(css.contains("transition-property:filter;"), "{css}");
    }

    #[test]
    fn filters_are_spaced_apart() {
        let mut style = nsh_core::Style::default();
        style
            .set(
                "filter",
                nsh_core::StyleValue::Str("grayscale(0.5) blur(2px)"),
            )
            .unwrap();
        style
            .set(
                "backdropFilter",
                nsh_core::StyleValue::Str("blur(8px) saturate(1.5)"),
            )
            .unwrap();
        let (css, _) = view_css(&style.view);
        assert!(css.contains("filter:grayscale(0.5) blur(2px);"), "{css}");
        assert!(
            css.contains("backdrop-filter:blur(8px) saturate(1.5);"),
            "{css}"
        );
    }

    fn commands(id: u32, command: DesktopCommand) -> String {
        let mut out = Out::new();
        encode_command(&mut out, id, &Command::Desktop(Box::new(command)));
        out.finish()
    }

    #[test]
    // WindowAttributes is non-exhaustive outside nsh-core.
    #[allow(clippy::field_reassign_with_default)]
    fn the_main_windows_title_is_the_pages() {
        let mut attributes = WindowAttributes::default();
        attributes.title = Some("Inbox".to_owned());
        let set = || DesktopCommand::SetAttributes(Box::new(attributes.clone()));
        assert_eq!(
            commands(nsh_core::ROOT_ID, set()),
            r#"[["cmd",1,"setTitle","Inbox"]]"#
        );
        // Another window's, other attributes and requests: the browser's.
        assert_eq!(commands(nsh_core::ROOT_ID + 2, set()), "[]");
        assert_eq!(
            commands(
                nsh_core::ROOT_ID,
                DesktopCommand::SetAttributes(Box::default())
            ),
            "[]"
        );
        assert_eq!(
            commands(
                nsh_core::ROOT_ID,
                DesktopCommand::Request(WindowRequest::Focus)
            ),
            "[]"
        );
    }

    #[test]
    fn listening_to_quit_requests_reaches_the_player() {
        assert_eq!(
            commands(nsh_core::ROOT_ID, DesktopCommand::SetQuitOnRequest(false)),
            r#"[["cmd",1,"quitOnRequest",false]]"#
        );
        assert_eq!(
            commands(nsh_core::ROOT_ID, DesktopCommand::SetQuitOnRequest(true)),
            r#"[["cmd",1,"quitOnRequest",true]]"#
        );
    }

    #[test]
    fn the_apps_quit_reaches_the_player() {
        assert_eq!(
            commands(nsh_core::ROOT_ID, DesktopCommand::Quit),
            r#"[["cmd",1,"quit"]]"#
        );
        // Restarting is the browser's (the user reloads).
        assert_eq!(commands(nsh_core::ROOT_ID, DesktopCommand::Restart), "[]");
    }

    /// The design tokens the core sends every page as it starts are no
    /// command the page ignores: nothing is drawn and nothing is logged.
    #[test]
    fn the_apps_tokens_are_no_unsupported_command() {
        let warnings = crate::test_log::warnings_of(|| {
            let mut out = Out::new();
            encode_command(
                &mut out,
                nsh_core::ROOT_ID,
                &Command::Tokens(std::sync::Arc::new(nsh_core::element::Tokens::default())),
            );
            assert_eq!(out.finish(), "[]");
        });
        assert_eq!(warnings, Vec::<String>::new());
    }

    #[test]
    fn a_videos_poster_reaches_the_browser() {
        let props = nsh_core::VideoProps {
            source: Some("https://example.com/clip.mp4".into()),
            poster: Some("https://example.com/poster.png".into()),
            ..Default::default()
        };
        let mut out = Out::new();
        encode(
            &mut out,
            &MountItem::NativeProps {
                id: 7,
                props: NativeProps::Video(Box::new(props)),
            },
        );
        assert_eq!(
            out.finish(),
            r#"[["video",7,"https://example.com/clip.mp4","https://example.com/poster.png",false,false,1,1,false,"contain",false,250]]"#
        );
    }

    #[test]
    fn a_native_components_props_and_commands_reach_the_browser() {
        let mut out = Out::new();
        encode(
            &mut out,
            &MountItem::ComponentProps {
                id: 4,
                props: vec![
                    (
                        "flvUrl".into(),
                        Some(serde_json::json!("https://cdn.test/a.flv")),
                    ),
                    ("muted".into(), None),
                ],
            },
        );
        encode(
            &mut out,
            &MountItem::Command {
                id: 4,
                command: Command::Native {
                    name: "seek".into(),
                    args: serde_json::json!({ "to": 3 }),
                },
            },
        );
        assert_eq!(
            out.finish(),
            r#"[["cprops",4,[["flvUrl","https://cdn.test/a.flv"],["muted"]]],["cmd",4,"native","seek",{"to":3}]]"#
        );
    }

    #[test]
    fn style_transform_stays_inline_in_op_s_instead_of_generating_css_classes() {
        let id = 99_991;
        let mut classes = Vec::new();
        for i in 0..(OWN_RULES_AFTER + 3) {
            let mut style = ViewStyle::default();
            style.background_color = Color::rgba(25, 51, 76, 255);
            style
                .transform
                .push(TransformKind::TranslateX, i as f32 + 0.5);
            let mut out = Out::new();
            encode(
                &mut out,
                &MountItem::ViewStyle {
                    id,
                    style: Box::new(style),
                },
            );
            let batch: serde_json::Value = serde_json::from_str(&out.finish()).unwrap();
            let items = batch.as_array().unwrap();
            let css_ops: Vec<_> = items.iter().filter(|it| it[0] == "css").collect();
            if i == 0 {
                assert_eq!(css_ops.len(), 1);
                assert!(!css_ops[0][2].as_str().unwrap().contains("transform"));
            } else {
                assert!(
                    css_ops.is_empty(),
                    "step {i} unexpectedly emitted css ops: {css_ops:?}"
                );
            }
            let s_op = items.iter().find(|it| it[0] == "s").unwrap();
            classes.push(s_op[2].as_str().unwrap().to_owned());
            assert_eq!(
                s_op[5].as_str().unwrap(),
                format!("translateX({}px)", i as f32 + 0.5)
            );
        }
        assert!(classes.iter().all(|c| c == &classes[0]));
        assert!(!classes[0].starts_with('i'));

        let mut reset_style = ViewStyle::default();
        reset_style.background_color = Color::rgba(25, 51, 76, 255);
        let mut out = Out::new();
        encode(
            &mut out,
            &MountItem::ViewStyle {
                id,
                style: Box::new(reset_style),
            },
        );
        let batch: serde_json::Value = serde_json::from_str(&out.finish()).unwrap();
        let s_op = batch
            .as_array()
            .unwrap()
            .iter()
            .find(|it| it[0] == "s")
            .unwrap();
        assert!(s_op[5].is_null());
    }

    /// A view style with background `rgb`.
    fn colored(id: u32, rgb: (u8, u8, u8)) -> MountItem {
        let mut style = ViewStyle::default();
        style.background_color = Color::rgba(rgb.0, rgb.1, rgb.2, 255);
        MountItem::ViewStyle {
            id,
            style: Box::new(style),
        }
    }

    /// The rules the page holds after each batch, as `nsh.js` keeps them:
    /// `css` defines (or replaces) one, `uncss` releases them.
    #[derive(Default)]
    struct Page {
        rules: std::collections::HashSet<String>,
        /// How many `css` items came.
        defined: usize,
        released: Vec<String>,
    }

    impl Page {
        fn apply(&mut self, out: Out) -> Vec<serde_json::Value> {
            let batch: serde_json::Value = serde_json::from_str(&out.finish()).unwrap();
            let items = batch.as_array().unwrap().clone();
            for (i, item) in items.iter().enumerate() {
                let name = |v: &serde_json::Value| v.as_str().unwrap().to_owned();
                match item[0].as_str().unwrap() {
                    "css" => {
                        self.defined += 1;
                        self.rules.insert(name(&item[1]));
                    }
                    "uncss" => {
                        assert_eq!(i, items.len() - 1, "released after the items");
                        for v in &item.as_array().unwrap()[1..] {
                            self.rules.remove(&name(v));
                            self.released.push(name(v));
                        }
                    }
                    _ => {}
                }
            }
            items
        }
    }

    #[test]
    fn deleted_views_leave_the_sheet_bounded() {
        CLASSES.with(|c| *c.borrow_mut() = Classes::default());
        const VIEWS: u32 = 20;
        const STYLES: u8 = 20;
        let mut page = Page::default();
        let mut next = 1_001;
        for round in 0..40u8 {
            let ids: Vec<u32> = (0..VIEWS)
                .map(|_| {
                    next += 2;
                    next
                })
                .collect();
            // Each view goes through 20 colors no view had before (a value
            // animated from JS): 16 shared classes, then its own rule.
            let mut out = Out::new();
            for (n, &id) in ids.iter().enumerate() {
                for step in 0..STYLES {
                    encode(&mut out, &colored(id, (round, n as u8, step)));
                }
            }
            let items = page.apply(out);
            let classes: Vec<_> = items
                .iter()
                .filter(|it| it[0] == "s")
                .map(|it| it[2].as_str().unwrap().to_owned())
                .collect();
            for (i, class) in classes.iter().enumerate() {
                let (id, step) = (ids[i / STYLES as usize], (i % STYLES as usize) as u8);
                if step < OWN_RULES_AFTER {
                    assert!(class.starts_with("nsh-"), "{class}");
                } else {
                    assert_eq!(class, &format!("i{id}"));
                }
            }
            let mut out = Out::new();
            for &id in &ids {
                encode(&mut out, &MountItem::Delete { id });
            }
            page.apply(out);
            // Without releases the sheet grows by 17 rules a view a round.
            assert!(
                page.rules.len() <= KEEP_UNUSED + (VIEWS as usize) * 17,
                "round {round}: {} rules",
                page.rules.len()
            );
        }
        // Every style is defined: 16 shared classes, then the view's own
        // rule four times.
        assert_eq!(page.defined, 40 * 20 * 20);
        CLASSES.with(|c| {
            let c = c.borrow();
            assert!(c.views.is_empty());
            assert!(c.shared.defined.len() <= KEEP_UNUSED);
            assert_eq!(c.shared.unused, c.shared.defined.len());
        });
        // A view's own rule is released once, with the view.
        for id in (1_003..next).step_by(2) {
            let own = format!("i{id}");
            assert_eq!(page.released.iter().filter(|n| **n == own).count(), 1);
        }
    }

    #[test]
    fn classes_live_views_use_stay_defined() {
        CLASSES.with(|c| *c.borrow_mut() = Classes::default());
        let mut page = Page::default();
        // A view that keeps a class, and one that goes back and forth
        // between two (a hover), while views come and go around them.
        let (kept, toggled) = (3, 5);
        // The classes the views use at the end of every batch.
        let mut out = Out::new();
        encode(&mut out, &colored(kept, (1, 2, 3)));
        encode(&mut out, &colored(toggled, (7, 8, 9)));
        page.apply(out);
        let first = page.defined;
        let live = page.rules.iter().cloned().collect::<Vec<_>>();
        let mut next = 101;
        for round in 0..60u8 {
            let mut out = Out::new();
            encode(&mut out, &colored(toggled, (4, 5, 6)));
            encode(&mut out, &colored(toggled, (7, 8, 9)));
            for i in 0..10u8 {
                next += 2;
                encode(&mut out, &colored(next, (round, i, 200)));
                encode(&mut out, &MountItem::Delete { id: next });
            }
            page.apply(out);
        }
        // The toggle's other class is defined once, and is unused at the
        // end of each batch: a release of the unused classes (once more
        // than `KEEP_UNUSED` gathered) may take it, and it is defined once
        // more after each such release, never on every toggle.
        let releases = 60 * 10 / KEEP_UNUSED;
        let toggle = page.defined - first - 60 * 10;
        assert!(
            (1..=1 + releases).contains(&toggle),
            "the toggle defined {toggle} classes"
        );
        // What the views use at the end of a batch is never released.
        for name in &live {
            assert!(page.rules.contains(name), "{name} was released");
            assert!(!page.released.contains(name));
        }
        assert!(page.released.len() >= 60 * 10 - KEEP_UNUSED);
    }

    #[test]
    fn the_next_app_defines_the_classes_it_uses() {
        CLASSES.with(|c| *c.borrow_mut() = Classes::default());
        let mut page = Page::default();
        let mut out = Out::new();
        encode(&mut out, &colored(3, (1, 2, 3)));
        page.apply(out);
        let first = page.defined;
        // The app stops without deleting its views (`nsh.js` releases
        // what the engine defined); the next has a view with the same id
        // and style.
        forget_classes();
        CLASSES.with(|c| assert!(c.borrow().views.is_empty()));
        let mut out = Out::new();
        encode(&mut out, &colored(3, (1, 2, 3)));
        page.apply(out);
        assert_eq!(page.defined, 2 * first, "the class is defined again");
    }
}
