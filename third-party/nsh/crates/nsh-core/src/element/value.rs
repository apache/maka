//! Values crossing between JS and Rust: shared strings, and the direct
//! conversion of props, event data, arguments and results from and to JS
//! values ([`JsValue`]) with their TypeScript types.

use std::{borrow::Borrow, fmt, ops::Deref, sync::Arc};

use super::js::{JsHost, JsIn, JsKind, JsOwned};
use crate::{JsonValue, style::Color};

/// A cheaply cloned string: a static string or a shared one.
#[derive(Clone)]
pub struct SharedString(Repr);

#[derive(Clone)]
enum Repr {
    Static(&'static str),
    Shared(Arc<str>),
}

impl SharedString {
    /// A static string, without allocating.
    pub const fn new_static(s: &'static str) -> Self {
        Self(Repr::Static(s))
    }

    /// The string.
    pub fn as_str(&self) -> &str {
        match &self.0 {
            Repr::Static(s) => s,
            Repr::Shared(s) => s,
        }
    }

    pub(crate) fn to_arc(&self) -> Arc<str> {
        match &self.0 {
            Repr::Static(s) => Arc::from(*s),
            Repr::Shared(s) => s.clone(),
        }
    }
}

impl Default for SharedString {
    fn default() -> Self {
        Self::new_static("")
    }
}

impl Deref for SharedString {
    type Target = str;

    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<str> for SharedString {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Borrow<str> for SharedString {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl PartialEq for SharedString {
    fn eq(&self, other: &Self) -> bool {
        let (a, b) = (self.as_str(), other.as_str());
        std::ptr::eq(a, b) || a == b
    }
}

impl Eq for SharedString {}

impl std::hash::Hash for SharedString {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.as_str().hash(state)
    }
}

impl PartialEq<str> for SharedString {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for SharedString {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl fmt::Debug for SharedString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl fmt::Display for SharedString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<&'static str> for SharedString {
    fn from(s: &'static str) -> Self {
        Self::new_static(s)
    }
}

impl From<String> for SharedString {
    fn from(s: String) -> Self {
        Self(Repr::Shared(s.into()))
    }
}

impl From<crate::FontFeatureSettings> for SharedString {
    fn from(settings: crate::FontFeatureSettings) -> Self {
        settings.css().into()
    }
}

impl From<Arc<str>> for SharedString {
    fn from(s: Arc<str>) -> Self {
        Self(Repr::Shared(s))
    }
}

impl From<&SharedString> for SharedString {
    fn from(s: &SharedString) -> Self {
        s.clone()
    }
}

/// A prop value JS sent that does not fit the prop's type.
#[derive(Debug, Clone, PartialEq)]
pub struct PropError(pub String);

impl PropError {
    /// "expected `ty`, got `value`".
    pub fn expected(ty: &str, value: &JsonValue) -> Self {
        let mut got = value.to_string();
        if got.len() > 40 {
            got.truncate(40);
            got.push('…');
        }
        Self(format!("expected {ty}, got {got}"))
    }
}

impl fmt::Display for PropError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PropError {}

/// The named TypeScript types the declarations use (`AlertButton`,
/// `BarStyle`), declared once each.
#[derive(Debug, Clone, Default)]
pub struct TsTypes {
    types: std::collections::BTreeMap<&'static str, String>,
}

impl TsTypes {
    /// Type `name`, declared by `declaration` (`interface ... {}` or
    /// `type ... = ...;`, with its doc comment) the first time.
    pub fn declare(
        &mut self,
        name: &'static str,
        declaration: impl FnOnce(&mut TsTypes) -> String,
    ) -> String {
        if !self.types.contains_key(name) {
            // Present while it is built: a type naming itself stops here.
            self.types.insert(name, String::new());
            let text = declaration(self);
            self.types.insert(name, text);
        }
        name.to_owned()
    }

    /// Class `def`'s type: its name (the class is declared with the set's
    /// classes, which include every class a registered signature names:
    /// [`super::Registry::class`]).
    pub fn class(&mut self, def: &'static super::ClassDef) -> String {
        def.name.to_owned()
    }

    /// Adds `other`'s types.
    pub(crate) fn merge(&mut self, other: &TsTypes) {
        for (name, text) in &other.types {
            self.types.entry(name).or_insert_with(|| text.clone());
        }
    }

    pub(crate) fn declarations(&self) -> impl Iterator<Item = &str> {
        self.types.values().map(String::as_str)
    }
}

/// A function giving a TypeScript type (declaring the named types it uses).
pub type TsType = fn(&mut TsTypes) -> String;

/// `T`'s [`JsValue::ts_type`], or one giving nothing in builds without
/// declarations ([`super::DECLARATIONS`]): what generated code calls, so
/// runtimes link none of the TypeScript.
#[doc(hidden)]
pub const fn ts_of<T: JsValue>() -> TsType {
    if super::DECLARATIONS {
        T::ts_type
    } else {
        |_| String::new()
    }
}

/// An enum of unit variants that is a string union in JS
/// (`#[derive(PropEnum)]` implements it).
pub trait PropEnum: JsValue {
    /// The variant's JS name (`SemiBold` is `"semiBold"`).
    fn js_name(&self) -> &'static str;
}

/// A type props, event data, and the arguments and results of classes and
/// functions can have: how it converts from and to JS values (directly,
/// in the JS call or when JS receives it) and its TypeScript type.
/// `#[derive(PropEnum)]` implements it for enums of unit variants,
/// `#[derive(JsObject)]` for structs and internally tagged enums.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot cross to JS",
    note = "a `#[class]` / `#[module]` member returning `Later<T>` (or `Result<Later<T>, E>`) must spell that type out: the macro reads the signature's tokens and does not see through a type alias"
)]
pub trait JsValue: Sized {
    /// Its TypeScript type (`string`, `AlertButton`), declaring the named
    /// types it uses in `types`.
    fn ts_type(types: &mut TsTypes) -> String;

    /// The value of JS value `value`.
    fn from_js(value: JsIn<'_>) -> Result<Self, PropError>;

    /// The value as a JS value of `host`.
    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError>;

    /// Whether a render function of these values (`Renderer<Self>`) gets
    /// them as its arguments, spread from the JS array the value is
    /// ([`InContext`]'s), so `Renderer<InContext<A, B>>` is `(value: A,
    /// context: B) => JSX.Element`.
    #[doc(hidden)]
    const RENDER_SPREAD: bool = false;

    /// The parameters of a render function of these values, in
    /// TypeScript (`value: T`).
    #[doc(hidden)]
    fn render_params(types: &mut TsTypes) -> String {
        format!("value: {}", Self::ts_type(types))
    }
}

/// The parameters of a render function of `T`s ([`JsValue::render_params`]),
/// or none in builds without declarations, as [`ts_of`].
#[doc(hidden)]
pub const fn render_params_of<T: JsValue>() -> TsType {
    if super::DECLARATIONS {
        T::render_params
    } else {
        |_| String::new()
    }
}

impl JsValue for bool {
    fn ts_type(_types: &mut TsTypes) -> String {
        "boolean".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        value.as_bool().ok_or_else(|| value.expected("a boolean"))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        Ok(JsOwned::new(host, host.new_bool(*self)))
    }
}

/// Whether `n` is a whole number in the range of a `bits`-bit integer: what
/// an integer parameter, prop or field takes (a fraction, `NaN`,
/// `Infinity` or a value out of range is a mistake, not something to round
/// or clamp).
pub(crate) fn fits(n: f64, signed: bool, bits: u32) -> bool {
    if !n.is_finite() || n.fract() != 0.0 {
        return false;
    }
    let (lo, hi) = if signed {
        let half = 2f64.powi(bits as i32 - 1);
        (-half, half)
    } else {
        (0.0, 2f64.powi(bits as i32))
    };
    n >= lo && n < hi
}

macro_rules! number {
    ($check:ident: $($ty:ty),*) => {$(
        impl JsValue for $ty {
            fn ts_type(_types: &mut TsTypes) -> String {
                "number".into()
            }

            fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
                let n = value.as_number().ok_or_else(|| value.expected("a number"))?;
                number!(@$check $ty, n, value);
                Ok(n as $ty)
            }

            /// Above 2^53 an integer is the nearest number JS has.
            fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
                Ok(JsOwned::new(host, host.new_number(*self as f64)))
            }
        }
    )*};
    // A float takes any number.
    (@any $ty:ty, $n:ident, $value:ident) => {};
    (@whole $ty:ty, $n:ident, $value:ident) => {
        if !fits($n, <$ty>::MIN != 0, <$ty>::BITS) {
            return Err($value.expected(concat!("an integer that fits ", stringify!($ty))));
        }
    };
}

number!(any: f32, f64);

/// A number of points.
impl JsValue for crate::geometry::Points {
    fn ts_type(_types: &mut TsTypes) -> String {
        "number".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        f32::from_js(value).map(Self)
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        self.0.to_js(host)
    }
}

/// A number of unrounded device pixels.
impl JsValue for crate::geometry::ScaledPixels {
    fn ts_type(_types: &mut TsTypes) -> String {
        "number".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        f32::from_js(value).map(Self)
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        self.0.to_js(host)
    }
}

/// An angle, a number of radians (as `Math.PI` and the canvas's `arc`
/// take them).
impl JsValue for crate::geometry::Radians {
    fn ts_type(_types: &mut TsTypes) -> String {
        "number".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        f32::from_js(value).map(Self)
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        self.0.to_js(host)
    }
}

/// A font weight: `"normal"` (400), `"bold"` (700), or an integer 100–900.
impl JsValue for super::FontWeight {
    fn ts_type(_types: &mut TsTypes) -> String {
        "\"normal\" | \"bold\" | number".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if let Some(n) = value.as_number() {
            if n.is_finite() && n.fract() == 0.0 && (100.0..=900.0).contains(&n) {
                return Ok(Self(n as u16));
            }
            return Err(value.expected("a font weight (\"normal\", \"bold\", or 100–900)"));
        }
        if let Some(s) = value.as_string() {
            let weight = match s.as_str() {
                "normal" => Some(Self::NORMAL),
                "bold" => Some(Self::BOLD),
                _ => None,
            };
            return weight
                .ok_or_else(|| value.expected("a font weight (\"normal\", \"bold\", or 100–900)"));
        }
        Err(value.expected("a font weight (\"normal\", \"bold\", or 100–900)"))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        self.0.to_js(host)
    }
}

/// A fraction, a number (`0.35` is 35%, as `opacity` takes it).
impl JsValue for crate::geometry::Percentage {
    fn ts_type(_types: &mut TsTypes) -> String {
        "number".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        f32::from_js(value).map(Self)
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        self.0.to_js(host)
    }
}

/// A length of points or a percentage of a reference length the prop
/// names, as CSS writes them: a number of points, or `"50%"` (TS
/// ``number | `${number}%` ``). A length in rems, which only Rust makes,
/// reads back as its CSS text (`"1.5rem"`).
impl JsValue for crate::geometry::DefiniteLength {
    fn ts_type(_types: &mut TsTypes) -> String {
        "number | `${number}%`".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        use crate::geometry::{AbsoluteLength, DefiniteLength, Percentage, Points};
        if let Some(n) = value.as_number() {
            return Ok(DefiniteLength::Absolute(AbsoluteLength::Points(Points(
                n as f32,
            ))));
        }
        value
            .as_string()
            .as_deref()
            .and_then(percent)
            .map(|p| DefiniteLength::Fraction(Percentage(p / 100.0)))
            .ok_or_else(|| value.expected("a number of points or a percentage (\"50%\")"))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        use crate::geometry::{AbsoluteLength, DefiniteLength};
        match *self {
            DefiniteLength::Absolute(AbsoluteLength::Points(p)) => p.to_js(host),
            DefiniteLength::Absolute(AbsoluteLength::Rems(r)) => {
                Ok(JsOwned::new(host, host.new_string(&format!("{}rem", r.0))?))
            }
            DefiniteLength::Fraction(f) => Ok(JsOwned::new(
                host,
                host.new_string(&format!("{}%", f.0 * 100.0))?,
            )),
        }
    }
}

/// The number of a CSS percentage (`"62.5%"` is 62.5); `None` for
/// anything else.
fn percent(text: &str) -> Option<f32> {
    let n: f32 = text.trim().strip_suffix('%')?.trim_end().parse().ok()?;
    n.is_finite().then_some(n)
}
number!(whole: i16, i32, i64, u16, u32, u64, usize);

/// A whole number of pixels (an image's size).
impl JsValue for crate::geometry::DevicePixels {
    fn ts_type(types: &mut TsTypes) -> String {
        i32::ts_type(types)
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        i32::from_js(value).map(Self)
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        self.0.to_js(host)
    }
}

/// A size in pixels: TS's `PixelSize` (`{ width, height }`).
impl JsValue for crate::geometry::Size<crate::geometry::DevicePixels> {
    fn ts_type(_types: &mut TsTypes) -> String {
        "PixelSize".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if value.kind() != JsKind::Object {
            return Err(value.expected("an object with width and height"));
        }
        let side = |key: &str| -> Result<crate::geometry::DevicePixels, PropError> {
            let v = value.field(key)?;
            crate::geometry::DevicePixels::from_js(v.get())
                .map_err(|e| PropError(format!("`{key}`: {e}")))
        };
        Ok(Self::new(side("width")?, side("height")?))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let owned = JsOwned::new(host, host.new_object()?);
        let object = owned.get().raw();
        host.set_field(object, "width", self.width.to_js(host)?.into_raw())?;
        host.set_field(object, "height", self.height.to_js(host)?.into_raw())?;
        Ok(owned)
    }
}

/// A field of a JS object, its key named in the error.
fn field_of<T: JsValue>(value: JsIn<'_>, key: &str) -> Result<T, PropError> {
    let v = value.field(key)?;
    T::from_js(v.get()).map_err(|e| PropError(format!("`{key}`: {e}")))
}

/// Reads a derived object's field, preserving absence separately from a
/// nullable value so the caller can apply its declared default.
#[doc(hidden)]
#[inline(never)]
pub fn object_field<T: JsValue>(
    value: JsIn<'_>,
    key: &str,
    nullable: bool,
) -> Result<Option<T>, PropError> {
    // Share the host calls and error formatting across fields of one type.
    // Inlining this into every style part bloats the runtime.
    let owned = value.field(key)?;
    let value = owned.get();
    if value.kind() == JsKind::Undefined || (!nullable && value.is_nullish()) {
        Ok(None)
    } else {
        T::from_js(value)
            .map(Some)
            .map_err(|e| PropError(format!("`{key}`: {e}")))
    }
}

/// A position in points: TS's `Point` (`{ x, y }`), as events carry it.
impl JsValue for crate::geometry::Point<crate::geometry::Points> {
    fn ts_type(_types: &mut TsTypes) -> String {
        "Point".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if value.kind() != JsKind::Object {
            return Err(value.expected("an object with x and y"));
        }
        Ok(Self::new(field_of(value, "x")?, field_of(value, "y")?))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let owned = JsOwned::new(host, host.new_object()?);
        let object = owned.get().raw();
        host.set_field(object, "x", self.x.to_js(host)?.into_raw())?;
        host.set_field(object, "y", self.y.to_js(host)?.into_raw())?;
        Ok(owned)
    }
}

/// A size in points: TS's `Size` (`{ width, height }`).
impl JsValue for crate::geometry::Size<crate::geometry::Points> {
    fn ts_type(_types: &mut TsTypes) -> String {
        "Size".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if value.kind() != JsKind::Object {
            return Err(value.expected("an object with width and height"));
        }
        Ok(Self::new(
            field_of(value, "width")?,
            field_of(value, "height")?,
        ))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let owned = JsOwned::new(host, host.new_object()?);
        let object = owned.get().raw();
        host.set_field(object, "width", self.width.to_js(host)?.into_raw())?;
        host.set_field(object, "height", self.height.to_js(host)?.into_raw())?;
        Ok(owned)
    }
}

/// What an image shows, as `<Image>`'s `src` takes it (a Rust component's
/// image prop): decoded by `<Image>`'s own decoder and declared with its
/// type, so the two take the same values (a URL, an `asset:/` or `data:`
/// URI, a `blob:` URL, an imported `ImageAsset` with its size and scales).
/// A `blob:` URL takes its blob's bytes from the VM, as `<Image>`'s does
/// ([`super::JsHost::image_blob`]). An empty string is an empty source: no
/// image.
impl JsValue for super::ImageSrc {
    fn ts_type(types: &mut TsTypes) -> String {
        <crate::ImageSource as crate::js::host::HostValue>::ts_type(types)
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        use crate::js::host::{HostCx, HostValue};
        // A source is a string or a small object, decoded when the prop is
        // set: through JSON, `<Image>`'s decoder reads it as it reads a
        // host prop.
        let json = value.to_json()?;
        let input = super::animated::JsonInput(Some(&json));
        match crate::ImageSource::decode(&input, &mut HostCx::default()) {
            Some(source) => {
                let (uri, data) = match source.uri.starts_with("blob:") {
                    true => match value.host().image_blob(&source.uri) {
                        Some((key, data)) => (key, Some(data)),
                        None => (source.uri, None),
                    },
                    false => (source.uri, None),
                };
                Ok(Self {
                    uri: uri.into(),
                    size: source.size.map(|s| (s.width.0, s.height.0)),
                    scales: source.scales,
                    data,
                })
            }
            None if json.as_str() == Some("") => Ok("".into()),
            None => Err(value.expected("a URL or an imported image")),
        }
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        if self.size.is_none() && self.scales.is_empty() {
            return self.uri.to_js(host);
        }
        let owned = JsOwned::new(host, host.new_object()?);
        let object = owned.get().raw();
        host.set_field(object, "url", self.uri.to_js(host)?.into_raw())?;
        if let Some((w, h)) = self.size {
            let size =
                crate::geometry::size(crate::geometry::Points(w), crate::geometry::Points(h));
            host.set_field(object, "size", size.to_js(host)?.into_raw())?;
        }
        if !self.scales.is_empty() {
            let scales: Vec<f32> = self.scales.iter().collect();
            host.set_field(object, "scales", scales.to_js(host)?.into_raw())?;
        }
        Ok(owned)
    }
}

/// An element's state for screen readers, as a view's `accessibilityState`
/// takes it: a component taking it as its own prop (`Button`) decodes it as
/// the view does, so the two take the same values.
impl JsValue for crate::AccessibilityState {
    fn ts_type(types: &mut TsTypes) -> String {
        <Self as crate::js::host::HostValue>::ts_type(types)
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        use crate::js::host::{HostCx, HostValue};
        let json = value.to_json()?;
        let input = super::animated::JsonInput(Some(&json));
        Self::decode(&input, &mut HostCx::default())
            .ok_or_else(|| value.expected("an accessibility state"))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        use crate::Checked;
        let tristate = |c: Checked| match c {
            Checked::True => true.to_js(host),
            Checked::False => false.to_js(host),
            Checked::Mixed => Ok(JsOwned::new(host, host.new_string("mixed")?)),
        };
        let owned = JsOwned::new(host, host.new_object()?);
        let object = owned.get().raw();
        for (key, on) in [
            ("disabled", self.disabled),
            ("selected", self.selected),
            ("busy", self.busy),
            ("hasPopup", self.has_popup),
            ("invalid", self.invalid),
        ] {
            if on {
                host.set_field(object, key, true.to_js(host)?.into_raw())?;
            }
        }
        if let Some(c) = self.checked {
            host.set_field(object, "checked", tristate(c)?.into_raw())?;
        }
        if let Some(c) = self.pressed {
            host.set_field(object, "pressed", tristate(c)?.into_raw())?;
        }
        if let Some(e) = self.expanded {
            host.set_field(object, "expanded", e.to_js(host)?.into_raw())?;
        }
        if let Some(current) = self.current {
            use crate::AccessibilityCurrent as C;
            let value = match current {
                C::True => true.to_js(host)?,
                C::Page => JsOwned::new(host, host.new_string("page")?),
                C::Step => JsOwned::new(host, host.new_string("step")?),
                C::Location => JsOwned::new(host, host.new_string("location")?),
                C::Date => JsOwned::new(host, host.new_string("date")?),
                C::Time => JsOwned::new(host, host.new_string("time")?),
            };
            host.set_field(object, "current", value.into_raw())?;
        }
        Ok(owned)
    }
}

/// A rectangle in points: TS's `Bounds` (`{ origin, size }`), as events
/// carry it.
impl JsValue for crate::geometry::Bounds<crate::geometry::Points> {
    fn ts_type(_types: &mut TsTypes) -> String {
        "Bounds".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if value.kind() != JsKind::Object {
            return Err(value.expected("an object with origin and size"));
        }
        Ok(Self::new(
            field_of(value, "origin")?,
            field_of(value, "size")?,
        ))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let owned = JsOwned::new(host, host.new_object()?);
        let object = owned.get().raw();
        host.set_field(object, "origin", self.origin.to_js(host)?.into_raw())?;
        host.set_field(object, "size", self.size.to_js(host)?.into_raw())?;
        Ok(owned)
    }
}

/// A length on each side, in points, as a host element's `hitSlop` takes
/// it (TS `number | Partial<Edges>`): one number for every side, or the
/// sides named, each left out 0. A Rust component's prop of the host
/// prop's meaning (`Button`'s `hitSlop`) takes the same values. To JS it
/// is the four sides.
impl JsValue for crate::geometry::Edges<crate::geometry::Points> {
    fn ts_type(_types: &mut TsTypes) -> String {
        "number | Partial<Edges>".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        use crate::geometry::Points;
        let length = |n: Option<f64>| match n {
            Some(n) if n.is_finite() => Ok(Points(n as f32)),
            _ => Err(value.expected("a number or `{ top?, right?, bottom?, left? }`")),
        };
        if let Some(n) = value.as_number() {
            return length(Some(n)).map(Self::all);
        }
        if value.kind() != JsKind::Object {
            return Err(value.expected("a number or `{ top?, right?, bottom?, left? }`"));
        }
        let side = |key: &str| -> Result<Points, PropError> {
            let field = value.field(key)?;
            let field = field.get();
            match field.is_nullish() {
                true => Ok(Points(0.0)),
                false => length(field.as_number()),
            }
        };
        Ok(Self {
            top: side("top")?,
            right: side("right")?,
            bottom: side("bottom")?,
            left: side("left")?,
        })
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let owned = JsOwned::new(host, host.new_object()?);
        let object = owned.get().raw();
        host.set_field(object, "top", self.top.to_js(host)?.into_raw())?;
        host.set_field(object, "right", self.right.to_js(host)?.into_raw())?;
        host.set_field(object, "bottom", self.bottom.to_js(host)?.into_raw())?;
        host.set_field(object, "left", self.left.to_js(host)?.into_raw())?;
        Ok(owned)
    }
}

/// The modifier keys held: TS's `Modifiers` (`{ control, alt, shift,
/// platform, altGraph }`, GPUI's names), as press events carry them. A missing key
/// is not held.
impl JsValue for crate::keymap::Modifiers {
    fn ts_type(_types: &mut TsTypes) -> String {
        "Modifiers".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if value.kind() != JsKind::Object {
            return Err(value.expected("an object of modifier keys"));
        }
        let held = |key: &str| -> Result<bool, PropError> {
            Ok(field_of::<Option<bool>>(value, key)?.unwrap_or(false))
        };
        Ok(Self {
            ctrl: held("control")?,
            alt: held("alt")?,
            shift: held("shift")?,
            cmd: held("platform")?,
            alt_graph: held("altGraph")?,
        })
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let owned = JsOwned::new(host, host.new_object()?);
        let object = owned.get().raw();
        for (key, held) in [
            ("control", self.ctrl),
            ("alt", self.alt),
            ("shift", self.shift),
            ("platform", self.cmd),
            ("altGraph", self.alt_graph),
        ] {
            host.set_field(object, key, held.to_js(host)?.into_raw())?;
        }
        Ok(owned)
    }
}

/// What the user pasted into an input or editor: TS's `PasteEvent`
/// (`{ text, html, files, tooLarge, uris }`), as `<Input>`'s `onPaste`
/// delivers it (`files` as `File`s).
impl JsValue for crate::PasteEvent {
    fn ts_type(_types: &mut TsTypes) -> String {
        "PasteEvent".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        Err(value.expected("no value: a paste event is only reported"))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let owned = JsOwned::new(host, host.new_object()?);
        let object = owned.get().raw();
        host.set_field(object, "text", self.text.to_js(host)?.into_raw())?;
        host.set_field(object, "html", self.html.to_js(host)?.into_raw())?;
        let mut files = Vec::with_capacity(self.files.len());
        for file in &self.files {
            files.push(JsOwned::new(
                host,
                host.new_file(&file.data, &file.mime, &file.name, None)?,
            ));
        }
        let files = JsOwned::new(
            host,
            host.new_array(files.into_iter().map(JsOwned::into_raw).collect())?,
        );
        host.set_field(object, "files", files.into_raw())?;
        let mut too_large = Vec::with_capacity(self.too_large.len());
        for file in &self.too_large {
            let unread = JsOwned::new(host, host.new_object()?);
            let raw = unread.get().raw();
            host.set_field(raw, "name", file.name.to_js(host)?.into_raw())?;
            host.set_field(raw, "type", file.mime.to_js(host)?.into_raw())?;
            host.set_field(raw, "size", file.len.to_js(host)?.into_raw())?;
            too_large.push(unread);
        }
        let too_large = JsOwned::new(
            host,
            host.new_array(too_large.into_iter().map(JsOwned::into_raw).collect())?,
        );
        host.set_field(object, "tooLarge", too_large.into_raw())?;
        host.set_field(object, "uris", self.uris.to_js(host)?.into_raw())?;
        Ok(owned)
    }
}

impl JsValue for SharedString {
    fn ts_type(_types: &mut TsTypes) -> String {
        "string".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        value
            .as_string()
            .map(Into::into)
            .ok_or_else(|| value.expected("a string"))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        Ok(JsOwned::new(host, host.new_string(self.as_str())?))
    }
}

impl JsValue for String {
    fn ts_type(_types: &mut TsTypes) -> String {
        "string".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        value.as_string().ok_or_else(|| value.expected("a string"))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        Ok(JsOwned::new(host, host.new_string(self)?))
    }
}

/// A CSS color string from JS (`"#2563eb"`, `"rgb(0 0 0 / 0.5)"`), as
/// [`Color`] takes it: the color of Rust components' props.
impl JsValue for crate::Hsla {
    fn ts_type(types: &mut TsTypes) -> String {
        Color::ts_type(types)
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        Color::from_js(value).map(Into::into)
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        Color::from(*self).to_js(host)
    }
}

/// A CSS color string from JS (`"#2563eb"`, `"rgb(0 0 0 / 0.5)"`).
impl JsValue for Color {
    fn ts_type(_types: &mut TsTypes) -> String {
        "string".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        value
            .as_string()
            .as_deref()
            .and_then(Color::parse)
            .ok_or_else(|| value.expected("a color"))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        Ok(JsOwned::new(
            host,
            host.new_string(&format!("#{:08x}", self.0))?,
        ))
    }
}

/// A node JS passes (an element, a `ref`: TS `ViewRef`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeRef(pub crate::NodeId);

impl JsValue for NodeRef {
    fn ts_type(_types: &mut TsTypes) -> String {
        "ViewRef".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        value
            .host()
            .node(value.raw())
            .map(NodeRef)
            .ok_or_else(|| value.expected("a node"))
    }

    /// The node's JS object (`null` once JS let it go).
    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        Ok(JsOwned::new(host, host.node_value(self.0)))
    }
}

/// Any value, as JSON (a real JSON API's data: `JSON.stringify`'s view of
/// the value).
impl JsValue for JsonValue {
    fn ts_type(_types: &mut TsTypes) -> String {
        "unknown".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        match value.kind() {
            JsKind::Undefined => Ok(JsonValue::Null),
            _ => value.to_json(),
        }
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        Ok(JsOwned::new(host, host.json(self)?))
    }
}

/// `null` (and `undefined`) is `None`.
impl<T: JsValue> JsValue for Option<T> {
    fn ts_type(types: &mut TsTypes) -> String {
        format!("{} | null", T::ts_type(types))
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if value.is_nullish() {
            Ok(None)
        } else {
            T::from_js(value).map(Some)
        }
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        match self {
            Some(v) => v.to_js(host),
            None => Ok(JsOwned::new(host, host.null())),
        }
    }
}

/// Bytes are a `Uint8Array` (a `Buffer` is one too), not an array of
/// numbers: `u8` is no [`JsValue`], so this and the arrays below never
/// overlap.
impl JsValue for Vec<u8> {
    fn ts_type(_types: &mut TsTypes) -> String {
        "Uint8Array".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        value
            .as_bytes()
            .ok_or_else(|| value.expected("a Uint8Array"))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        Ok(JsOwned::new(host, host.new_bytes(self)?))
    }
}

fn map_from_js<V: JsValue, M: FromIterator<(String, V)>>(value: JsIn<'_>) -> Result<M, PropError> {
    if value.kind() != JsKind::Object {
        return Err(value.expected("an object"));
    }
    value
        .keys()?
        .into_iter()
        .map(|key| {
            let field = value.field(&key)?;
            let v = V::from_js(field.get()).map_err(|e| PropError(format!("`{key}`: {e}")))?;
            Ok((key, v))
        })
        .collect()
}

fn map_to_js<'a, 'b, V: JsValue + 'b>(
    entries: impl IntoIterator<Item = (&'b String, &'b V)>,
    host: &'a dyn JsHost,
) -> Result<JsOwned<'a>, PropError> {
    let object = JsOwned::new(host, host.new_object()?);
    let raw = object.get().raw();
    for (key, value) in entries {
        host.set_field(raw, key, value.to_js(host)?.into_raw())?;
    }
    Ok(object)
}

/// An object of values by string key (`process.env`, typed dictionaries):
/// `Record<string, V>`.
impl<V: JsValue> JsValue for std::collections::BTreeMap<String, V> {
    fn ts_type(types: &mut TsTypes) -> String {
        format!("Record<string, {}>", V::ts_type(types))
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        map_from_js(value)
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        map_to_js(self, host)
    }
}

/// An object of values by string key (`Record<string, V>`).
impl<V: JsValue, S: std::hash::BuildHasher + Default> JsValue
    for std::collections::HashMap<String, V, S>
{
    fn ts_type(types: &mut TsTypes) -> String {
        format!("Record<string, {}>", V::ts_type(types))
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        map_from_js(value)
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        map_to_js(self, host)
    }
}

/// A time is a `Date` (its milliseconds since the Unix epoch).
impl JsValue for std::time::SystemTime {
    fn ts_type(_types: &mut TsTypes) -> String {
        "Date".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        let millis = value
            .as_date()
            .filter(|m| m.is_finite())
            .ok_or_else(|| value.expected("a valid Date"))?;
        let since = std::time::Duration::from_secs_f64(millis.abs() / 1000.0);
        let time = if millis < 0.0 {
            std::time::UNIX_EPOCH.checked_sub(since)
        } else {
            std::time::UNIX_EPOCH.checked_add(since)
        };
        time.ok_or_else(|| value.expected("a Date in range"))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let millis = match self.duration_since(std::time::UNIX_EPOCH) {
            Ok(since) => since.as_secs_f64() * 1000.0,
            Err(before) => -before.duration().as_secs_f64() * 1000.0,
        };
        Ok(JsOwned::new(host, host.new_date(millis)?))
    }
}

impl<T: JsValue> JsValue for Vec<T> {
    fn ts_type(types: &mut TsTypes) -> String {
        format!("({})[]", T::ts_type(types))
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        let len = value
            .array_len()?
            .ok_or_else(|| value.expected("an array"))?;
        // The length is JS's (the host limits what it reads): reserve a
        // bounded amount up front.
        let mut out = Vec::with_capacity(len.min(1024));
        for i in 0..len {
            let item = value.index(i)?;
            out.push(T::from_js(item.get()).map_err(|e| PropError(format!("[{i}]: {e}")))?);
        }
        Ok(out)
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        // Owned until the array takes them: an item failing frees the
        // ones made before.
        let mut items = Vec::with_capacity(self.len());
        for item in self {
            items.push(item.to_js(host)?);
        }
        let raws = items.into_iter().map(JsOwned::into_raw).collect();
        Ok(JsOwned::new(host, host.new_array(raws)?))
    }
}

/// A value and what surrounds it: `[value, context]` in JS. A render
/// function of these (`Renderer<InContext<T, C>>`) gets the two as its
/// arguments, `(value: T, context: C) => JSX.Element` (`TextView`'s
/// `renderImage(image, { link })`); a Rust closure takes
/// `|InContext(value, context)| ..`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InContext<T, C>(pub T, pub C);

impl<A: JsValue, B: JsValue> JsValue for InContext<A, B> {
    const RENDER_SPREAD: bool = true;

    fn ts_type(types: &mut TsTypes) -> String {
        format!("[{}, {}]", A::ts_type(types), B::ts_type(types))
    }

    fn render_params(types: &mut TsTypes) -> String {
        format!(
            "value: {}, context: {}",
            A::ts_type(types),
            B::ts_type(types)
        )
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        let len = value
            .array_len()?
            .ok_or_else(|| value.expected("an array of two"))?;
        if len != 2 {
            return Err(value.expected("an array of two"));
        }
        let a = value.index(0)?;
        let a = A::from_js(a.get()).map_err(|e| PropError(format!("[0]: {e}")))?;
        let b = value.index(1)?;
        let b = B::from_js(b.get()).map_err(|e| PropError(format!("[1]: {e}")))?;
        Ok(InContext(a, b))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let a = self.0.to_js(host)?;
        let b = self.1.to_js(host)?;
        Ok(JsOwned::new(
            host,
            host.new_array(vec![a.into_raw(), b.into_raw()])?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{JsIn, JsValue, percent};
    use crate::element::{JsObject, json_host::JsonHost};

    #[derive(Debug, PartialEq, JsObject)]
    #[prop(exact)]
    struct ObjectFields {
        required: String,
        optional: Option<String>,
        #[prop(default)]
        count: u32,
        #[prop(default = 7)]
        custom: u32,
        #[prop(default = Some(9))]
        nullable: Option<u32>,
    }

    #[test]
    fn object_fields_keep_defaults_nulls_and_error_paths() {
        let host = JsonHost::default();
        let read = |json| {
            let raw = host.value(json);
            ObjectFields::from_js(JsIn::new(&host, raw))
        };
        let absent = read(serde_json::json!({ "required": "ok" })).unwrap();
        assert_eq!(
            absent,
            ObjectFields {
                required: "ok".into(),
                optional: None,
                count: 0,
                custom: 7,
                nullable: Some(9),
            }
        );
        let nulls = read(serde_json::json!({
            "required": "ok", "optional": null, "count": null, "custom": null, "nullable": null,
        }))
        .unwrap();
        assert_eq!(
            nulls,
            ObjectFields {
                nullable: None,
                ..absent
            }
        );
        let values = read(serde_json::json!({
            "required": "yes", "optional": "there", "count": 2, "custom": 3, "nullable": 4,
        }))
        .unwrap();
        assert_eq!(
            values,
            ObjectFields {
                required: "yes".into(),
                optional: Some("there".into()),
                count: 2,
                custom: 3,
                nullable: Some(4),
            }
        );
        for json in [
            serde_json::json!({}),
            serde_json::json!({ "required": null }),
        ] {
            assert_eq!(read(json).unwrap_err().0, "`required` is missing");
        }
        assert_eq!(
            read(serde_json::json!({ "required": "ok", "unknown": true }))
                .unwrap_err()
                .0,
            "unknown field `unknown`",
        );
        let error = read(serde_json::json!({ "required": "ok", "count": "bad" }))
            .unwrap_err()
            .0;
        assert!(error.starts_with("`count`: "), "{error}");
    }

    #[test]
    fn native_desktop_bounds_keep_flat_fractional_js_numbers() {
        use crate::desktop::NativeDesktopBounds;
        let host = JsonHost::default();
        let json = serde_json::json!({"x": -12.5, "y": 2.25, "width": 220.5, "height": 140.25});
        let raw = host.value(json.clone());
        let bounds = NativeDesktopBounds::from_js(JsIn::new(&host, raw)).unwrap();
        assert_eq!(host.read(bounds.to_js(&host).unwrap()).unwrap(), json);
    }

    /// Fields of one `Option` type in a row are read and written in a
    /// loop: as each would be on its own.
    #[derive(Debug, Default, PartialEq, JsObject)]
    struct Runs {
        first: Option<u32>,
        a: Option<String>,
        b: Option<String>,
        c: Option<String>,
        d: Option<String>,
        #[prop(skip_none)]
        e: Option<u32>,
        #[prop(skip_none)]
        f: Option<u32>,
        #[prop(skip_none)]
        g: Option<u32>,
        #[prop(skip_none)]
        h: Option<u32>,
        #[prop(default = Some(1))]
        last: Option<u32>,
    }

    #[test]
    fn runs_of_option_fields_read_and_write_as_fields() {
        let host = JsonHost::default();
        let read = |json| Runs::from_js(JsIn::new(&host, host.value(json)));
        let runs = read(serde_json::json!({
            "first": 1, "a": "a", "c": null, "d": "d", "f": 6, "h": 8,
        }))
        .unwrap();
        assert_eq!(
            runs,
            Runs {
                first: Some(1),
                a: Some("a".into()),
                d: Some("d".into()),
                f: Some(6),
                h: Some(8),
                last: Some(1),
                ..Runs::default()
            }
        );
        assert_eq!(
            host.read(runs.to_js(&host).unwrap()),
            Some(serde_json::json!({
                "first": 1, "a": "a", "b": null, "c": null, "d": "d", "f": 6, "h": 8, "last": 1,
            }))
        );
        let error = read(serde_json::json!({ "a": "a", "c": 3, "g": "bad" }))
            .unwrap_err()
            .0;
        assert!(error.starts_with("`c`: "), "{error}");
    }

    /// `to_json` writes an object as JS sees it (an unset optional field is
    /// `null`) and `from_json` reads it back.
    #[test]
    fn objects_write_to_json_and_read_back() {
        use crate::element::{from_json, to_json};
        let object = ObjectFields {
            required: "yes".into(),
            optional: None,
            count: 2,
            custom: 3,
            nullable: Some(4),
        };
        let json = to_json(&object).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "required": "yes", "optional": null, "count": 2, "custom": 3, "nullable": 4,
            })
        );
        assert_eq!(from_json::<ObjectFields>(&json).unwrap(), object);
        assert_eq!(to_json(&vec![object]).unwrap(), serde_json::json!([json]));
    }

    /// An image prop takes what `<Image>`'s `src` takes, read by the same
    /// decoder and declared with the same type: a URL, an imported asset
    /// with its size and scales, an empty string (no image); anything else
    /// is refused. It goes back to JS in the form it came in.
    #[test]
    fn image_sources_read_as_images_read_them() {
        use crate::element::{ImageSrc, TsTypes};
        let host = JsonHost::default();
        let read = |json| ImageSrc::from_js(JsIn::new(&host, host.value(json)));
        let url = read(serde_json::json!("https://example.com/ada.png")).unwrap();
        assert_eq!(url, ImageSrc::from("https://example.com/ada.png"));
        assert_eq!(
            host.read(url.to_js(&host).unwrap()),
            Some(serde_json::json!("https://example.com/ada.png"))
        );
        let asset = serde_json::json!({
            "url": "asset:/ada.png",
            "size": { "width": 48, "height": 48 },
            "scales": [1, 2, 2.5, 3],
        });
        let read_asset = read(asset).unwrap();
        assert_eq!(read_asset.size, Some((48.0, 48.0)));
        assert_eq!(
            read_asset.scales.iter().collect::<Vec<_>>(),
            [1.0, 2.0, 3.0]
        );
        // Written back, it reads as the same asset (whatever form its
        // numbers take in JSON).
        let written = host.read(read_asset.to_js(&host).unwrap()).unwrap();
        assert_eq!(read(written).unwrap(), read_asset);
        assert!(read(serde_json::json!("")).unwrap().is_empty());
        // A host without blobs keeps a `blob:` URL as it is, with no bytes.
        let blob = read(serde_json::json!("blob:nsh://app/1")).unwrap();
        assert_eq!((blob.uri.as_str(), blob.data), ("blob:nsh://app/1", None));
        for bad in [
            serde_json::json!(3),
            serde_json::json!({ "uri": "https://example.com/a.png" }),
            serde_json::json!(true),
        ] {
            assert!(read(bad.clone()).is_err(), "{bad}");
        }
        assert_eq!(
            ImageSrc::ts_type(&mut TsTypes::default()),
            <crate::ImageSource as crate::js::host::HostValue>::ts_type(&mut TsTypes::default())
        );
    }

    /// A percentage as CSS writes it; anything else is not one.
    #[test]
    fn percentages_read_as_css_writes_them() {
        assert_eq!(percent("50%"), Some(50.0));
        assert_eq!(percent(" 62.5 %"), Some(62.5));
        assert_eq!(percent("-10%"), Some(-10.0));
        assert_eq!(percent("50"), None);
        assert_eq!(percent("50px"), None);
        assert_eq!(percent("%"), None);
        assert_eq!(percent("NaN%"), None);
    }

    #[test]
    fn font_weight_reads_strings_and_numbers() {
        use crate::element::{FontWeight, TsTypes, from_json, to_json};

        assert_eq!(
            FontWeight::ts_type(&mut TsTypes::default()),
            "\"normal\" | \"bold\" | number"
        );
        assert_eq!(
            from_json::<FontWeight>(&serde_json::json!(600)).unwrap(),
            FontWeight::SEMIBOLD
        );
        assert_eq!(
            from_json::<FontWeight>(&serde_json::json!("normal")).unwrap(),
            FontWeight::NORMAL
        );
        assert_eq!(
            from_json::<FontWeight>(&serde_json::json!("bold")).unwrap(),
            FontWeight::BOLD
        );
        assert_eq!(
            to_json(&FontWeight::SEMIBOLD).unwrap(),
            serde_json::json!(600)
        );
        let host = JsonHost::default();
        assert!(
            FontWeight::from_js(JsIn::new(&host, host.value(serde_json::json!(f64::NAN)))).is_err()
        );
        for bad in [
            serde_json::json!(0),
            serde_json::json!(99),
            serde_json::json!(901),
            serde_json::json!(600.5),
            serde_json::json!("semibold"),
            serde_json::json!("600"),
            serde_json::json!(""),
            serde_json::json!({}),
            serde_json::json!(null),
        ] {
            assert!(from_json::<FontWeight>(&bad).is_err(), "{bad}");
        }
    }

    /// Generic `BTreeMap<String, V>` and `HashMap<String, V, S>` convert
    /// directly through `JsHost`, declare `Record<string, V>` (registering
    /// named value types), and report key-scoped errors.
    #[test]
    fn generic_maps_round_trip_and_declare_ts_types() {
        use std::{
            collections::{BTreeMap, HashMap},
            time::{Duration, SystemTime, UNIX_EPOCH},
        };

        use rustc_hash::FxHashMap;

        use crate::element::{JsHost, TsTypes, from_json, to_json};

        // Backward compatibility for `BTreeMap<String, String>`.
        let mut types = TsTypes::default();
        assert_eq!(
            BTreeMap::<String, String>::ts_type(&mut types),
            "Record<string, string>"
        );
        let env = BTreeMap::from([
            ("HOME".to_owned(), "/root".to_owned()),
            ("LANG".to_owned(), "en_US".to_owned()),
        ]);
        let env_json = to_json(&env).unwrap();
        assert_eq!(
            env_json,
            serde_json::json!({ "HOME": "/root", "LANG": "en_US" })
        );
        assert_eq!(
            from_json::<BTreeMap<String, String>>(&env_json).unwrap(),
            env
        );

        // Nested `JsObject` values register their named TS declarations.
        let mut types = TsTypes::default();
        assert_eq!(
            BTreeMap::<String, ObjectFields>::ts_type(&mut types),
            "Record<string, ObjectFields>"
        );
        assert!(
            types
                .declarations()
                .any(|d| d.starts_with("export interface ObjectFields {"))
        );

        let mut fx_types = TsTypes::default();
        assert_eq!(
            FxHashMap::<String, ObjectFields>::ts_type(&mut fx_types),
            "Record<string, ObjectFields>"
        );
        assert!(
            fx_types
                .declarations()
                .any(|d| d.starts_with("export interface ObjectFields {"))
        );

        let item = ObjectFields {
            required: "ok".into(),
            optional: Some("opt".into()),
            count: 3,
            custom: 7,
            nullable: None,
        };
        let btree = BTreeMap::from([("first".to_owned(), item)]);
        let btree_json = to_json(&btree).unwrap();
        assert_eq!(
            from_json::<BTreeMap<String, ObjectFields>>(&btree_json).unwrap(),
            btree
        );

        // Nested collection values (`BTreeMap<String, Vec<String>>`).
        assert_eq!(
            BTreeMap::<String, Vec<String>>::ts_type(&mut TsTypes::default()),
            "Record<string, (string)[]>"
        );
        let nested_vec = BTreeMap::from([
            ("tags".to_owned(), vec!["rust".to_owned(), "ts".to_owned()]),
            ("empty".to_owned(), vec![]),
        ]);
        let nested_vec_json = to_json(&nested_vec).unwrap();
        assert_eq!(
            from_json::<BTreeMap<String, Vec<String>>>(&nested_vec_json).unwrap(),
            nested_vec
        );

        // `HashMap` with default hasher and custom hasher (`FxHashMap`).
        let hash = HashMap::from([
            ("a".to_owned(), vec!["x".to_owned(), "y".to_owned()]),
            ("b".to_owned(), vec![]),
        ]);
        let hash_json = to_json(&hash).unwrap();
        assert_eq!(
            from_json::<HashMap<String, Vec<String>>>(&hash_json).unwrap(),
            hash
        );

        let mut fx: FxHashMap<String, Option<u32>> = FxHashMap::default();
        fx.insert("present".to_owned(), Some(42));
        fx.insert("absent".to_owned(), None);
        let fx_json = to_json(&fx).unwrap();
        assert_eq!(
            from_json::<FxHashMap<String, Option<u32>>>(&fx_json).unwrap(),
            fx
        );

        // Empty maps and non-JSON `JsValue` values (`Uint8Array`, `Date`).
        assert_eq!(
            from_json::<BTreeMap<String, i32>>(&serde_json::json!({})).unwrap(),
            BTreeMap::new()
        );
        assert_eq!(
            from_json::<HashMap<String, i32>>(&serde_json::json!({})).unwrap(),
            HashMap::new()
        );
        let bytes = BTreeMap::from([("bin".to_owned(), vec![1u8, 2, 255])]);
        let bytes_json = to_json(&bytes).unwrap();
        assert_eq!(
            from_json::<BTreeMap<String, Vec<u8>>>(&bytes_json).unwrap(),
            bytes
        );
        assert_eq!(
            BTreeMap::<String, Vec<u8>>::ts_type(&mut TsTypes::default()),
            "Record<string, Uint8Array>"
        );
        let times = BTreeMap::from([(
            "created".to_owned(),
            UNIX_EPOCH + Duration::from_millis(1_700_000_000_000),
        )]);
        let times_json = to_json(&times).unwrap();
        assert_eq!(
            from_json::<BTreeMap<String, SystemTime>>(&times_json).unwrap(),
            times
        );
        assert_eq!(
            BTreeMap::<String, SystemTime>::ts_type(&mut TsTypes::default()),
            "Record<string, Date>"
        );

        // Non-object inputs are rejected (including `undefined` and arrays).
        let host = JsonHost::default();
        assert!(
            BTreeMap::<String, i32>::from_js(JsIn::new(&host, host.undefined()))
                .unwrap_err()
                .0
                .starts_with("expected an object, got ")
        );
        for bad in [
            serde_json::json!(null),
            serde_json::json!([1, 2]),
            serde_json::json!(42),
            serde_json::json!("text"),
            serde_json::json!(true),
        ] {
            let err = from_json::<BTreeMap<String, i32>>(&bad).unwrap_err().0;
            assert!(err.starts_with("expected an object, got "), "{bad}: {err}");
            let err = from_json::<HashMap<String, i32>>(&bad).unwrap_err().0;
            assert!(err.starts_with("expected an object, got "), "{bad}: {err}");
        }

        // Value errors carry the offending key path.
        let bad_val = serde_json::json!({ "good": 1, "bad": "nope" });
        let err = from_json::<BTreeMap<String, i32>>(&bad_val).unwrap_err().0;
        assert!(err.starts_with("`bad`: "), "{err}");
        let err = from_json::<HashMap<String, i32>>(&bad_val).unwrap_err().0;
        assert!(err.starts_with("`bad`: "), "{err}");

        let bad_nested = serde_json::json!({ "item": {} });
        let err = from_json::<BTreeMap<String, ObjectFields>>(&bad_nested)
            .unwrap_err()
            .0;
        assert_eq!(err, "`item`: `required` is missing");
    }

    /// A change applied to a row.
    #[derive(Debug, PartialEq, JsObject)]
    #[prop(tag = "kind", exact)]
    enum RowChange {
        /// Updates fields on a row.
        #[prop(alias = "edit")]
        UpdateRow {
            id: u64,
            #[prop(skip_none)]
            note: Option<String>,
            #[prop(default = 1)]
            version: u32,
            #[prop(rename = "nested_obj")]
            nested: Option<ObjectFields>,
        },
        Delete {
            id: u64,
        },
        Reset,
    }

    /// A typed cell value using named-field variants.
    #[derive(Debug, PartialEq, JsObject)]
    #[prop(tag = "type", exact)]
    enum CellValue {
        Int { value: i64 },
        Text { value: String },
        Null,
    }

    /// A recursive tree node.
    #[derive(Debug, PartialEq, JsObject)]
    #[prop(tag = "type")]
    enum TreeNode {
        Leaf { label: String },
        Branch { children: Vec<TreeNode> },
    }

    #[test]
    fn tagged_enum_round_trips_and_declares_union() {
        use crate::element::{TsTypes, from_json, to_json};

        let mut types = TsTypes::default();
        assert_eq!(RowChange::ts_type(&mut types), "RowChange");
        let decls = types.declarations().collect::<Vec<_>>().join("\n");
        assert!(
            decls.contains("export interface ObjectFields {"),
            "nested JsObject should be registered: {decls}"
        );
        assert!(
            decls.contains(
                concat!(
                    "/** A change applied to a row. */\n",
                    "export type RowChange =\n",
                    "  /** Updates fields on a row. */\n",
                    "  | { kind: \"updateRow\" | \"edit\"; id: number; note?: string | null; version?: number; nested_obj?: ObjectFields | null }\n",
                    "  | { kind: \"delete\"; id: number }\n",
                    "  | { kind: \"reset\" };",
                )
            ),
            "{decls}"
        );

        let update = RowChange::UpdateRow {
            id: 7,
            note: None,
            version: 2,
            nested: None,
        };
        let json = to_json(&update).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "kind": "updateRow", "id": 7, "version": 2, "nested_obj": null })
        );
        assert_eq!(from_json::<RowChange>(&json).unwrap(), update);

        // Alias + defaulted field + skip_none present.
        assert_eq!(
            from_json::<RowChange>(&serde_json::json!({ "kind": "edit", "id": 9, "note": "ok" }))
                .unwrap(),
            RowChange::UpdateRow {
                id: 9,
                note: Some("ok".into()),
                version: 1,
                nested: None,
            }
        );

        // Unit variant.
        let reset = to_json(&RowChange::Reset).unwrap();
        assert_eq!(reset, serde_json::json!({ "kind": "reset" }));
        assert_eq!(from_json::<RowChange>(&reset).unwrap(), RowChange::Reset);

        // CellValue-style named payload variants.
        let mut cell_types = TsTypes::default();
        assert_eq!(CellValue::ts_type(&mut cell_types), "CellValue");
        let cell_decl = cell_types.declarations().collect::<Vec<_>>().join("\n");
        assert_eq!(
            cell_decl,
            concat!(
                "/** A typed cell value using named-field variants. */\n",
                "export type CellValue =\n",
                "  | { type: \"int\"; value: number }\n",
                "  | { type: \"text\"; value: string }\n",
                "  | { type: \"null\" };",
            )
        );
        let int_json = to_json(&CellValue::Int { value: -42 }).unwrap();
        assert_eq!(int_json, serde_json::json!({ "type": "int", "value": -42 }));
        assert_eq!(
            from_json::<CellValue>(&int_json).unwrap(),
            CellValue::Int { value: -42 }
        );
        assert_eq!(
            from_json::<CellValue>(&serde_json::json!({ "type": "null" })).unwrap(),
            CellValue::Null
        );

        // Error paths.
        assert!(
            from_json::<RowChange>(&serde_json::json!("reset"))
                .unwrap_err()
                .0
                .contains("an object")
        );
        assert_eq!(
            from_json::<RowChange>(&serde_json::json!({ "id": 1 }))
                .unwrap_err()
                .0,
            "`kind` is missing"
        );
        assert_eq!(
            from_json::<RowChange>(&serde_json::json!({ "kind": null }))
                .unwrap_err()
                .0,
            "`kind` is missing"
        );
        let non_str = from_json::<RowChange>(&serde_json::json!({ "kind": 42 }))
            .unwrap_err()
            .0;
        assert!(non_str.starts_with("`kind`: "), "{non_str}");
        let unknown = from_json::<RowChange>(&serde_json::json!({ "kind": "nope" }))
            .unwrap_err()
            .0;
        assert!(
            unknown.starts_with("`kind`: ") && unknown.contains("\"updateRow\""),
            "{unknown}"
        );
        assert_eq!(
            from_json::<RowChange>(&serde_json::json!({ "kind": "delete" }))
                .unwrap_err()
                .0,
            "`id` is missing"
        );
        assert!(
            from_json::<RowChange>(&serde_json::json!({ "kind": "delete", "id": "bad" }))
                .unwrap_err()
                .0
                .starts_with("`id`: ")
        );
        assert_eq!(
            from_json::<RowChange>(&serde_json::json!({ "kind": "reset", "extra": 1 }))
                .unwrap_err()
                .0,
            "unknown field `extra`"
        );
        assert_eq!(
            from_json::<RowChange>(&serde_json::json!({ "kind": "delete", "id": 1, "extra": 1 }))
                .unwrap_err()
                .0,
            "unknown field `extra`"
        );
    }

    #[test]
    fn recursive_tagged_enum_round_trips_and_declares_once() {
        use crate::element::{TsTypes, from_json, to_json};

        let mut types = TsTypes::default();
        assert_eq!(TreeNode::ts_type(&mut types), "TreeNode");
        let decl = types.declarations().collect::<Vec<_>>().join("\n");
        assert_eq!(
            decl,
            concat!(
                "/** A recursive tree node. */\n",
                "export type TreeNode =\n",
                "  | { type: \"leaf\"; label: string }\n",
                "  | { type: \"branch\"; children: (TreeNode)[] };",
            )
        );

        let tree = TreeNode::Branch {
            children: vec![TreeNode::Leaf { label: "a".into() }],
        };
        let json = to_json(&tree).unwrap();
        assert_eq!(from_json::<TreeNode>(&json).unwrap(), tree);
    }

    /// Pure unit tagged enum (verifies no unused `types` warning).
    #[derive(Debug, PartialEq, JsObject)]
    #[prop(tag = "status")]
    enum UnitOnlyStatus {
        Ready,
        #[prop(rename = "in_progress")]
        InProgress,
    }

    /// Edge-case tagged enum: hygiene (`host`, `object`), raw ident (`r#type`),
    /// empty named variant, bare `#[prop(default)]`, non-exact extra keys,
    /// non-identifier tag/field names, and `*/` inside doc comments.
    #[derive(Debug, PartialEq, JsObject)]
    #[prop(tag = "@type")]
    enum EdgeCaseUnion {
        /// Contains a comment closer `*/` that must be escaped.
        #[prop(rename = "with-fields")]
        WithFields {
            host: String,
            object: u32,
            r#type: String,
            #[prop(default)]
            count: u32,
            #[prop(rename = "foo-bar")]
            foo_bar: Option<String>,
        },
        Empty {},
    }

    #[test]
    fn tagged_enum_edge_cases_hygiene_quoting_and_non_exact() {
        use crate::element::{TsTypes, from_json, to_json};

        // Unit-only enum + variant rename.
        let mut unit_types = TsTypes::default();
        assert_eq!(UnitOnlyStatus::ts_type(&mut unit_types), "UnitOnlyStatus");
        let unit_decl = unit_types.declarations().collect::<Vec<_>>().join("\n");
        assert!(
            unit_decl.contains("| { status: \"in_progress\" }"),
            "{unit_decl}"
        );
        assert_eq!(
            to_json(&UnitOnlyStatus::InProgress).unwrap(),
            serde_json::json!({ "status": "in_progress" })
        );
        assert_eq!(
            from_json::<UnitOnlyStatus>(&serde_json::json!({ "status": "in_progress" })).unwrap(),
            UnitOnlyStatus::InProgress
        );

        // `exact` rejects fields belonging to another variant.
        assert_eq!(
            from_json::<RowChange>(&serde_json::json!({ "kind": "delete", "id": 1, "version": 2 }))
                .unwrap_err()
                .0,
            "unknown field `version`"
        );

        // Edge-case enum: hygiene, quoting, JSDoc escaping, bare default, non-exact, empty named.
        let mut edge_types = TsTypes::default();
        assert_eq!(EdgeCaseUnion::ts_type(&mut edge_types), "EdgeCaseUnion");
        let edge_decl = edge_types.declarations().collect::<Vec<_>>().join("\n");
        assert!(
            edge_decl.contains(r"*\/"),
            "escaped JSDoc closer: {edge_decl}"
        );
        assert!(
            edge_decl.contains(
                r#"| { "@type": "with-fields"; host: string; object: number; type: string; count?: number; "foo-bar"?: string | null }"#
            ),
            "{edge_decl}"
        );
        assert!(
            edge_decl.contains(r#"| { "@type": "empty" }"#),
            "{edge_decl}"
        );

        // Non-exact ignores extra keys, bare #[prop(default)] yields 0.
        let decoded: EdgeCaseUnion = from_json(&serde_json::json!({
            "@type": "with-fields",
            "host": "a",
            "object": 3,
            "type": "raw",
            "foo-bar": "baz",
            "ignoredExtra": true,
        }))
        .unwrap();
        assert_eq!(
            decoded,
            EdgeCaseUnion::WithFields {
                host: "a".into(),
                object: 3,
                r#type: "raw".into(),
                count: 0,
                foo_bar: Some("baz".into()),
            }
        );
        let round_trip = to_json(&decoded).unwrap();
        assert_eq!(
            round_trip,
            serde_json::json!({
                "@type": "with-fields",
                "host": "a",
                "object": 3,
                "type": "raw",
                "count": 0,
                "foo-bar": "baz",
            })
        );
        assert_eq!(from_json::<EdgeCaseUnion>(&round_trip).unwrap(), decoded);

        let empty_json = to_json(&EdgeCaseUnion::Empty {}).unwrap();
        assert_eq!(empty_json, serde_json::json!({ "@type": "empty" }));
        assert_eq!(
            from_json::<EdgeCaseUnion>(&empty_json).unwrap(),
            EdgeCaseUnion::Empty {}
        );
    }

    #[test]
    fn paste_event_js_value_shape() {
        use crate::{
            PasteEvent, PastedFile,
            element::{JsValue, TsTypes, from_json, to_json},
        };

        let mut types = TsTypes::default();
        assert_eq!(PasteEvent::ts_type(&mut types), "PasteEvent");
        assert!(types.declarations().next().is_none());
        assert!(from_json::<PasteEvent>(&serde_json::json!({})).is_err());

        let mut paste = PasteEvent::new("hello");
        paste.html = "<b>hello</b>".into();
        paste
            .too_large
            .push(PastedFile::too_large("clip.mp4", "video/mp4", 42));
        paste.uris.push("file:///tmp/a.png".into());
        assert_eq!(
            to_json(&paste).unwrap(),
            serde_json::json!({
                "text": "hello",
                "html": "<b>hello</b>",
                "files": [],
                "tooLarge": [{ "name": "clip.mp4", "type": "video/mp4", "size": 42 }],
                "uris": ["file:///tmp/a.png"],
            })
        );
    }
}
