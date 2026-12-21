//! The JS values `nsh/test`'s `expect` checks, kept as JS made them
//! ([`Kept`]) and compared as Jest compares them, in Rust over the test
//! file's VM ([`JsHost`]): `toBe` by `Object.is` ([`JsIn::same_value`]),
//! `toEqual` by Jest's recursive equality ([`equals`]), `toMatchObject` by
//! its subsets ([`first_subset_mismatch`]), `toContain` by `===`
//! ([`strict_equal`]). No value goes through JSON on the way: a `Date`,
//! a `Map` or a typed array is compared as what it is.
//!
//! A matcher reads values only while JS runs, so it returns a [`Check`],
//! which makes the comparison as its result goes back to JS (an `async`
//! one's too, once what it waited for settled).

use std::{collections::HashSet, rc::Rc};

use nsh_core::element::{
    CallbackHandle, JsClass, JsHost, JsIn, JsKind, JsOwned, JsValue, PropError, Ret, TsTypes,
};

/// A JS value as JS made it, kept to check later: what `expect` was
/// given, and what its matchers compare it with. Cheap to clone; the value
/// is released when the last clone goes.
#[derive(Clone)]
pub struct Kept(Rc<dyn CallbackHandle>);

impl Kept {
    /// The value, as a value of `host` to read.
    pub(crate) fn get<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, String> {
        self.0
            .value(host)
            .map(|raw| JsOwned::new(host, raw))
            .ok_or_else(|| "the value is gone: its VM stopped".to_owned())
    }
}

impl JsValue for Kept {
    fn ts_type(_types: &mut TsTypes) -> String {
        "unknown".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        value
            .host()
            .retain(value.raw())
            .map(Kept)
            .ok_or_else(|| PropError("values cannot be kept here".into()))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        self.get(host).map_err(PropError)
    }
}

/// A check a matcher makes once it can read the values: made as its result
/// goes back to JS (which has the VM at hand), it throws (or rejects) with
/// what did not hold.
pub struct Check(Box<CheckFn>);

type CheckFn = dyn FnOnce(&dyn JsHost) -> Result<(), String>;

impl Check {
    /// The check `f` makes.
    pub(crate) fn new(f: impl FnOnce(&dyn JsHost) -> Result<(), String> + 'static) -> Self {
        Self(Box::new(f))
    }
}

impl Ret for Check {
    fn ts_type(_types: &mut TsTypes) -> String {
        "void".into()
    }

    fn into_js<'a>(self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        (self.0)(host).map_err(PropError)?;
        Ok(JsOwned::new(host, host.undefined()))
    }
}

/// Whether `a === b`: `Object.is`, but `NaN` is not `NaN` and `0` is `-0`
/// (`toContain`, as `Array.prototype.indexOf` compares).
pub(crate) fn strict_equal(a: JsIn<'_>, b: JsIn<'_>) -> bool {
    match (a.kind(), b.kind()) {
        (JsKind::Number, JsKind::Number) => a.as_number() == b.as_number(),
        _ => a.same_value(b),
    }
}

/// Whether `a` equals `b` as Jest's `toEqual` says: `Object.is` for
/// primitives (`NaN` equals `NaN`, `0` is not `-0`); objects of one class,
/// member by member: own enumerable properties (one that is `undefined`
/// is as one missing), arrays item by item (holes are `undefined`), dates
/// by their time, regular expressions by source and flags, maps and sets by
/// their entries (in any order), `ArrayBuffer`s, typed arrays and
/// `DataView`s by their bytes, errors by name and message (and their own
/// properties); functions only by identity. Classes are not compared: an
/// instance equals a plain object with its properties.
pub(crate) fn equals(a: JsIn<'_>, b: JsIn<'_>) -> Result<bool, PropError> {
    Equality::new(false, false).eq(a, b)
}

/// Like [`equals`], returning `None` when equal or `Some(path)` with the first
/// mismatching JSONPath-like path (e.g. `$.items[2].price`, or `$` at root).
pub(crate) fn first_mismatch(a: JsIn<'_>, b: JsIn<'_>) -> Result<Option<String>, PropError> {
    let mut eq = Equality::new(false, true);
    if eq.eq(a, b)? {
        Ok(None)
    } else {
        Ok(Some(format_path(eq.mismatch.as_deref().unwrap_or(&[]))))
    }
}

/// Whether `value` matches `subset` as Jest's `toMatchObject` says: an
/// object (a plain object, an instance of a class) has each property of
/// `subset` (its own or inherited, as an error's `name`), each matching in
/// turn; an array has as many items, each matching; anything else equals
/// it as [`equals`] says. Returns `None` when `value` matches `subset` or
/// `Some(path)` with the first mismatching JSONPath-like path.
pub(crate) fn first_subset_mismatch(
    value: JsIn<'_>,
    subset: JsIn<'_>,
) -> Result<Option<String>, PropError> {
    let mut eq = Equality::new(true, true);
    if eq.eq(value, subset)? {
        Ok(None)
    } else {
        Ok(Some(format_path(eq.mismatch.as_deref().unwrap_or(&[]))))
    }
}

/// One step in a JSONPath-like mismatch path (`$.items[2].price`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum PathSegment {
    Prop(String),
    Index(usize),
}

/// Formats `segments` as a JSONPath-like path (`$`, `$.a.b`, `$.items[2].price`,
/// `$["kebab-key"]`).
fn format_path(segments: &[PathSegment]) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("$");
    for segment in segments {
        match segment {
            PathSegment::Index(i) => {
                let _ = write!(out, "[{i}]");
            }
            PathSegment::Prop(key) => {
                if is_js_identifier(key) {
                    out.push('.');
                    out.push_str(key);
                } else {
                    out.push('[');
                    out.push_str(&quoted(key));
                    out.push(']');
                }
            }
        }
    }
    out
}

/// Whether `key` can be written with dot notation in a JSONPath-like path.
fn is_js_identifier(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_' || first == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// A comparison in progress: the pairs of objects being compared, so a
/// value that holds itself compares with what the other holds there
/// (Jest's `aStack` / `bStack`).
struct Equality<'a> {
    stack: Vec<(JsIn<'a>, JsIn<'a>)>,
    /// `toMatchObject`: objects in `b` are subsets.
    subset: bool,
    /// Current traversal path from the root value.
    path: Vec<PathSegment>,
    /// First mismatch path recorded during traversal.
    mismatch: Option<Vec<PathSegment>>,
    /// Whether to record the first mismatch path (temporarily disabled during
    /// speculative `Map`/`Set` entry pairing).
    record_mismatch: bool,
}

impl<'a> Equality<'a> {
    fn new(subset: bool, record_mismatch: bool) -> Self {
        Self {
            stack: Vec::new(),
            subset,
            path: Vec::new(),
            mismatch: None,
            record_mismatch,
        }
    }

    fn record(&mut self) {
        if self.record_mismatch && self.mismatch.is_none() {
            self.mismatch = Some(self.path.clone());
        }
    }

    fn eq(&mut self, a: JsIn<'a>, b: JsIn<'a>) -> Result<bool, PropError> {
        if a.same_value(b) {
            return Ok(true);
        }
        let (Some(class_a), Some(class_b)) = (a.class(), b.class()) else {
            // A primitive, and a value it is not.
            self.record();
            return Ok(false);
        };
        if let Some(i) = self.stack.iter().position(|(x, _)| x.same_value(a)) {
            let eq = self.stack[i].1.same_value(b);
            if !eq {
                self.record();
            }
            return Ok(eq);
        }
        self.stack.push((a, b));
        let equal = if self.subset && class_b == JsClass::Object {
            self.has_subset(a, b)
        } else if class_a == class_b {
            self.eq_objects(a, b, class_a)
        } else {
            self.record();
            Ok(false)
        };
        self.stack.pop();
        equal
    }

    /// Objects `a` and `b`, both of class `class`.
    fn eq_objects(&mut self, a: JsIn<'a>, b: JsIn<'a>, class: JsClass) -> Result<bool, PropError> {
        Ok(match class {
            JsClass::Function => {
                self.record();
                false
            }
            JsClass::Date => {
                let eq = match (a.as_date(), b.as_date()) {
                    (Some(x), Some(y)) => x == y || (x.is_nan() && y.is_nan()),
                    _ => false,
                };
                if !eq {
                    self.record();
                }
                eq
            }
            JsClass::RegExp => {
                let eq = text(a, "source")? == text(b, "source")?
                    && text(a, "flags")? == text(b, "flags")?;
                if !eq {
                    self.record();
                }
                eq
            }
            JsClass::ArrayBuffer | JsClass::View(_) => {
                let eq = a.as_buffer() == b.as_buffer();
                if !eq {
                    self.record();
                }
                eq
            }
            JsClass::Map | JsClass::Set => {
                let prev = self.record_mismatch;
                self.record_mismatch = false;
                let eq = self.eq_entries(a, b)?;
                self.record_mismatch = prev;
                if !eq {
                    self.record();
                }
                eq
            }
            JsClass::Error => {
                if text(a, "name")? != text(b, "name")? {
                    self.path.push(PathSegment::Prop("name".into()));
                    self.record();
                    self.path.pop();
                    return Ok(false);
                }
                if text(a, "message")? != text(b, "message")? {
                    self.path.push(PathSegment::Prop("message".into()));
                    self.record();
                    self.path.pop();
                    return Ok(false);
                }
                self.eq_properties(a, b, None)?
            }
            JsClass::Array => {
                let len_a = a.array_len()?;
                let len_b = b.array_len()?;
                let common = len_a.unwrap_or(0).min(len_b.unwrap_or(0));
                for i in 0..common {
                    let (x, y) = (a.index(i)?, b.index(i)?);
                    self.path.push(PathSegment::Index(i));
                    let eq = self.eq(x.get(), y.get())?;
                    self.path.pop();
                    if !eq {
                        return Ok(false);
                    }
                }
                if len_a != len_b {
                    if let (Some(la), Some(lb)) = (len_a, len_b) {
                        self.path.push(PathSegment::Index(la.min(lb)));
                        self.record();
                        self.path.pop();
                    } else {
                        self.record();
                    }
                    return Ok(false);
                }
                self.eq_properties(a, b, Some(common))?
            }
            _ => self.eq_properties(a, b, None)?,
        })
    }

    /// The own enumerable properties of `a` and `b`, each equal; a property
    /// one of them lacks is `undefined` there. When `skip_indices_below` is
    /// `Some(n)`, canonical array index keys `0..n` are skipped because they
    /// were already compared element-by-element.
    fn eq_properties(
        &mut self,
        a: JsIn<'a>,
        b: JsIn<'a>,
        skip_indices_below: Option<usize>,
    ) -> Result<bool, PropError> {
        let mut keys = a.keys()?;
        let mut seen: HashSet<String> = keys.iter().cloned().collect();
        keys.extend(b.keys()?.into_iter().filter(|k| seen.insert(k.clone())));
        for key in keys {
            if let Some(limit) = skip_indices_below
                && key
                    .parse::<usize>()
                    .is_ok_and(|i| i < limit && i.to_string() == key)
            {
                continue;
            }
            let (x, y) = (a.field(&key)?, b.field(&key)?);
            self.path.push(PathSegment::Prop(key));
            let eq = self.eq(x.get(), y.get())?;
            self.path.pop();
            if !eq {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The entries of maps (`[key, value]` pairs) or sets `a` and `b`: as
    /// many, matched one-to-one in any order.
    fn eq_entries(&mut self, a: JsIn<'a>, b: JsIn<'a>) -> Result<bool, PropError> {
        let (Some(xs), Some(ys)) = (a.iterate()?, b.iterate()?) else {
            return Ok(false);
        };
        if xs.len() != ys.len() {
            return Ok(false);
        }
        let n = xs.len();
        let mut matched_by: Vec<Option<usize>> = vec![None; n];
        let mut seen = vec![false; n];
        for i in 0..n {
            seen.fill(false);
            if !self.pair_entry(i, &xs, &ys, &mut matched_by, &mut seen)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Finds an augmenting path in the bipartite match graph so `xs[i]` pairs
    /// with an entry in `ys` without unpairing any earlier `xs[..i]`.
    fn pair_entry(
        &mut self,
        i: usize,
        xs: &[JsOwned<'a>],
        ys: &[JsOwned<'a>],
        matched_by: &mut [Option<usize>],
        seen: &mut [bool],
    ) -> Result<bool, PropError> {
        let n = ys.len();
        // Try unmatched entries first (starting at `i` so same-order entries
        // match in O(n)), then try reassigning an already-matched entry when
        // subset matching is non-transitive.
        for reassign in [false, true] {
            for step in 0..n {
                let j = (i + step) % n;
                if seen[j] || matched_by[j].is_some() != reassign {
                    continue;
                }
                if !self.eq(xs[i].get(), ys[j].get())? {
                    continue;
                }
                seen[j] = true;
                if let Some(prev) = matched_by[j]
                    && !self.pair_entry(prev, xs, ys, matched_by, seen)?
                {
                    continue;
                }
                matched_by[j] = Some(i);
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether `value` has every property of object `subset`, each
    /// matching.
    fn has_subset(&mut self, value: JsIn<'a>, subset: JsIn<'a>) -> Result<bool, PropError> {
        if value.class().is_none() {
            self.record();
            return Ok(false);
        }
        for key in subset.keys()? {
            let (got, want) = (value.field(&key)?, subset.field(&key)?);
            let present = got.get().kind() != JsKind::Undefined || value.keys()?.contains(&key);
            self.path.push(PathSegment::Prop(key));
            if !present {
                self.record();
                self.path.pop();
                return Ok(false);
            }
            let eq = self.eq(got.get(), want.get())?;
            self.path.pop();
            if !eq {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// Property `key` of `v` as a string (`None`: not one).
fn text(v: JsIn<'_>, key: &str) -> Result<Option<String>, PropError> {
    Ok(v.field(key)?.get().as_string())
}

/// JS's truthiness of `v`.
pub(crate) fn truthy(v: JsIn<'_>) -> bool {
    match v.kind() {
        JsKind::Undefined | JsKind::Null => false,
        JsKind::Bool => v.as_bool() == Some(true),
        JsKind::Number => v.as_number().is_some_and(|n| n != 0.0 && !n.is_nan()),
        JsKind::String => v.as_string().is_some_and(|s| !s.is_empty()),
        // A big integer is falsy when it is zero; a symbol never is.
        JsKind::Other => !v
            .invoke("toString", &[])
            .is_ok_and(|s| s.get().as_string().as_deref() == Some("0")),
        JsKind::Array | JsKind::Function | JsKind::Object => true,
    }
}

/// `v` as failure messages show it: strings and keys quoted as JSON is,
/// arrays and objects compact (`["a",1]`, `{"a":1}`), what JSON cannot
/// say as JS would (`undefined`, `NaN`, `-0`, `Date(2024-01-01T00:00:00.000Z)`,
/// `/a+/i`, `Map {"a" => 1}`, `Set {1, 2}`, `Uint8Array [1,2]`, an
/// instance with its class's name, `[Circular]` for a value inside
/// itself). Unbounded: failure messages pass what they show through
/// [`shorten`] or [`show_pair`].
pub(crate) fn show(v: JsIn<'_>) -> String {
    let mut out = String::new();
    Shower { stack: Vec::new() }.write(v, &mut out);
    out
}

/// `shown` cut to `limit` characters, with `… (<n> more characters)` after
/// what is left, so a long value cannot flood a failure message.
pub(crate) fn shorten(shown: &str, limit: usize) -> String {
    let total = shown.chars().count();
    if total <= limit {
        return shown.to_owned();
    }
    let rest = total - limit;
    let mut preview: String = shown.chars().take(limit).collect();
    // A cut string keeps its closing quote, so the message still reads.
    if shown.starts_with('"') && !preview.ends_with('"') {
        preview.push('…');
        preview.push('"');
    } else {
        preview.push('…');
    }
    format!("{preview} ({})", crate::failure::more(rest, 0))
}

/// `shown` and `expected` cut around the first character where they
/// differ, each to about half of `limit`, so a long common prefix does not
/// hide why they differ; `…` marks where a value was cut.
pub(crate) fn show_pair(shown: &str, expected: &str, limit: usize) -> (String, String) {
    let total = shown.chars().count() + expected.chars().count();
    if total <= limit {
        return (shown.to_owned(), expected.to_owned());
    }
    let at = shown
        .chars()
        .zip(expected.chars())
        .take_while(|(a, b)| a == b)
        .count();
    let width = (limit / 2).saturating_sub(8);
    (window(shown, at, width), window(expected, at, width))
}

/// `value`'s characters around `at`, at most `width` of them, with `…`
/// where it was cut.
fn window(value: &str, at: usize, width: usize) -> String {
    let chars: Vec<char> = value.chars().collect();
    let len = chars.len();
    if len <= width {
        return value.to_owned();
    }
    if width == 0 {
        return "…".into();
    }
    let start = at.saturating_sub(width / 2).min(len - width);
    let end = start + width;
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.extend(&chars[start..end]);
    if end < len {
        out.push('…');
    }
    out
}

/// A number as JS writes it (`1`, `0.5`, `NaN`, `-0`).
pub(crate) fn number(n: f64) -> String {
    if n.is_nan() {
        "NaN".into()
    } else if n.is_infinite() {
        let sign = if n > 0.0 { "" } else { "-" };
        format!("{sign}Infinity")
    } else if n == 0.0 && n.is_sign_negative() {
        "-0".into()
    } else if n.fract() == 0.0 && n.abs() < 1e21 {
        format!("{n:.0}")
    } else {
        format!("{n}")
    }
}

struct Shower<'a> {
    /// The objects being written, for `[Circular]`.
    stack: Vec<JsIn<'a>>,
}

impl<'a> Shower<'a> {
    fn write(&mut self, v: JsIn<'a>, out: &mut String) {
        match v.kind() {
            JsKind::Undefined => out.push_str("undefined"),
            JsKind::Null => out.push_str("null"),
            JsKind::Bool => out.push_str(if v.as_bool() == Some(true) {
                "true"
            } else {
                "false"
            }),
            JsKind::Number => out.push_str(&number(v.as_number().unwrap_or(f64::NAN))),
            JsKind::String => out.push_str(&quoted(&v.as_string().unwrap_or_default())),
            JsKind::Other => {
                let text = v
                    .invoke("toString", &[])
                    .ok()
                    .and_then(|s| s.get().as_string())
                    .unwrap_or_else(|| v.describe());
                out.push_str(&text);
                if !text.starts_with("Symbol(") {
                    // A big integer.
                    out.push('n');
                }
            }
            JsKind::Array | JsKind::Function | JsKind::Object => {
                if self.stack.iter().any(|x| x.same_value(v)) {
                    out.push_str("[Circular]");
                    return;
                }
                self.stack.push(v);
                self.write_object(v, out);
                self.stack.pop();
            }
        }
    }

    fn write_object(&mut self, v: JsIn<'a>, out: &mut String) {
        let field = |key: &str| v.field(key).ok().and_then(|f| f.get().as_string());
        match v.class().unwrap_or(JsClass::Object) {
            JsClass::Array => {
                let len = v.array_len().ok().flatten().unwrap_or(0);
                out.push('[');
                for i in 0..len {
                    if i > 0 {
                        out.push(',');
                    }
                    match v.index(i) {
                        Ok(item) => self.write(item.get(), out),
                        Err(_) => out.push('?'),
                    }
                }
                out.push(']');
            }
            JsClass::Function => {
                let name = field("name").filter(|n| !n.is_empty());
                out.push_str(&format!(
                    "[Function {}]",
                    name.as_deref().unwrap_or("anonymous")
                ));
            }
            JsClass::Date => {
                let iso = v
                    .invoke("toISOString", &[])
                    .ok()
                    .and_then(|s| s.get().as_string())
                    .unwrap_or_else(|| "Invalid Date".into());
                out.push_str(&format!("Date({iso})"));
            }
            JsClass::RegExp => out.push_str(&format!(
                "/{}/{}",
                field("source").unwrap_or_default(),
                field("flags").unwrap_or_default()
            )),
            JsClass::Error => {
                let name = field("name").unwrap_or_else(|| "Error".into());
                let message = field("message").unwrap_or_default();
                out.push_str(&format!("{name}({})", quoted(&message)));
            }
            JsClass::Map | JsClass::Set => {
                let map = v.class() == Some(JsClass::Map);
                out.push_str(if map { "Map {" } else { "Set {" });
                let entries = v.iterate().ok().flatten().unwrap_or_default();
                for (i, entry) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    let entry = entry.get();
                    if map {
                        if let (Ok(key), Ok(value)) = (entry.index(0), entry.index(1)) {
                            self.write(key.get(), out);
                            out.push_str(" => ");
                            self.write(value.get(), out);
                        }
                    } else {
                        self.write(entry, out);
                    }
                }
                out.push('}');
            }
            JsClass::ArrayBuffer | JsClass::View("DataView") => {
                let name = if v.class() == Some(JsClass::ArrayBuffer) {
                    "ArrayBuffer"
                } else {
                    "DataView"
                };
                let bytes = v.as_buffer().unwrap_or_default();
                let bytes: Vec<String> = bytes.iter().map(u8::to_string).collect();
                out.push_str(&format!("{name} [{}]", bytes.join(",")));
            }
            JsClass::View(name) => {
                let len = v
                    .field("length")
                    .ok()
                    .and_then(|l| l.get().as_number())
                    .unwrap_or(0.0) as usize;
                out.push_str(name);
                out.push_str(" [");
                for i in 0..len {
                    if i > 0 {
                        out.push(',');
                    }
                    if let Ok(item) = v.index(i) {
                        self.write(item.get(), out);
                    }
                }
                out.push(']');
            }
            _ => {
                let class = v
                    .field("constructor")
                    .ok()
                    .and_then(|c| c.get().field("name").ok())
                    .and_then(|n| n.get().as_string())
                    .filter(|n| !n.is_empty() && n != "Object");
                if let Some(class) = class {
                    out.push_str(&class);
                    out.push(' ');
                }
                out.push('{');
                for (i, key) in v.keys().unwrap_or_default().iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&quoted(key));
                    out.push(':');
                    match v.field(key) {
                        Ok(value) => self.write(value.get(), out),
                        Err(_) => out.push('?'),
                    }
                }
                out.push('}');
            }
        }
    }
}

/// `s` quoted as JSON writes a string.
fn quoted(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| format!("{s:?}"))
}

#[cfg(test)]
mod tests {
    fn run(checks: &str) {
        let host = nsh_js::Host::with_options(nsh_js::HostOptions {
            ui_sets: vec![crate::module::registry()],
            ..Default::default()
        })
        .unwrap();
        let source = format!(
            r#"import {{ expect }} from "nsh/test";
{checks}"#
        );
        if let Err(e) = host.eval_source(&source) {
            panic!("{}", e.message);
        }
    }

    #[test]
    fn set_and_map_entries_match_one_to_one() {
        run(r#"
            expect(new Set([{ x: 1 }, { x: 1 }])).not.toEqual(new Set([{ x: 1 }, { x: 2 }]));
            expect(new Set([{ x: 1 }, { x: 2 }])).not.toEqual(new Set([{ x: 1 }, { x: 1 }]));
            expect(new Set([{ x: 1 }, { x: 2 }, { x: 1 }])).toEqual(new Set([{ x: 2 }, { x: 1 }, { x: 1 }]));

            expect(new Map([[{ k: 1 }, 1], [{ k: 1 }, 1]])).not.toEqual(new Map([[{ k: 1 }, 1], [{ k: 2 }, 2]]));
            expect(new Map([[{ k: 1 }, 1], [{ k: 2 }, 2]])).not.toEqual(new Map([[{ k: 1 }, 1], [{ k: 1 }, 1]]));
            expect(new Map([[{ k: 1 }, 1], [{ k: 2 }, 2], [{ k: 1 }, 1]])).toEqual(
                new Map([[{ k: 1 }, 1], [{ k: 1 }, 1], [{ k: 2 }, 2]])
            );

            // Self-referential sets still compare equal.
            const s1 = new Set();
            s1.add(s1);
            const s2 = new Set();
            s2.add(s2);
            expect(s1).toEqual(s2);
        "#);
    }

    #[test]
    fn subset_matching_finds_one_to_one_pairing_for_sets_and_maps() {
        run(r#"
            expect({ s: new Set([{ a: 1, b: 1 }, { a: 1, b: 2 }]) }).not.toMatchObject({
                s: new Set([{ a: 1 }, { a: 1, b: 3 }]),
            });
            expect({ s: new Set([{ a: 1 }, { a: 1 }]) }).not.toMatchObject({
                s: new Set([{ a: 1 }, { a: 1, b: 2 }]),
            });
            // Non-greedy pairing: { a: 1, b: 2 } matches both { a: 1 } and { a: 1, b: 2 },
            // while { a: 1 } matches only { a: 1 }.
            expect({ s: new Set([{ a: 1, b: 2 }, { a: 1 }]) }).toMatchObject({
                s: new Set([{ a: 1 }, { a: 1, b: 2 }]),
            });
            expect({ m: new Map([[{ a: 1, b: 2 }, 1], [{ a: 1 }, 1]]) }).toMatchObject({
                m: new Map([[{ a: 1 }, 1], [{ a: 1, b: 2 }, 1]]),
            });
        "#);
    }
}
