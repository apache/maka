//! `Intl` (ECMA-402) for what apps format most: `Intl.NumberFormat`
//! (decimal, percent, currency and unit styles; fraction and significant
//! digits; grouping; sign display; standard, scientific, engineering and
//! compact notation) and `Intl.DateTimeFormat` (the date and time fields,
//! `dateStyle` / `timeStyle`, 12- and 24-hour cycles; local time, UTC, a
//! fixed offset or a named zone the app ships), `Intl.ListFormat` (a
//! list joined with the language's conjunction, disjunction or unit
//! separator) and `Intl.RelativeTimeFormat` (a count in a unit as
//! "3 minutes ago" or "in 2 days", in the language's CLDR patterns), with
//! `format`, `formatToParts` and `resolvedOptions`;
//! and the locale-aware `toLocaleString` of numbers, BigInts and dates.
//! QuickJS has no `Intl`; this one formats natively, in Rust.
//!
//! The language data (`locale.rs`) is not CLDR: ICU4X's data for numbers
//! and dates in every locale would add megabytes to every app, a language
//! here is a JSON file of a few kilobytes. English is built in; the others
//! are the languages the app ships (nsh.json `locales`, the files of
//! `nsh-i18n`'s `data/`), which the bundle registers before the app runs
//! (`nsh:rt`'s `i18n`, [`add_languages`]). A locale without data resolves
//! to the next requested one, then the device's (`Environment::locale`),
//! then `en-US`. A language's data may say it writes numbers with digits
//! of its own (Persian's `arabext`), and a tag's numbering system
//! (`fa-u-nu-latn`, `en-US-u-nu-arab`) is honored where CLDR has its
//! digits: numbers and dates are written with them and with the symbols
//! the language has for that system, as browsers do (`locale.rs`).
//! `resolvedOptions().numberingSystem` names the system and `locale` the
//! tag with it. Local time is
//! `Date`'s, and is named as the zone it is computed in: as the C library
//! computing it reads that zone (`TZ`, `/etc/localtime`; the browser's on
//! the web), or where that is out of its sight (Windows, Android) as the
//! platform reports it (`LocaleSettings::time_zone`, `localeSettings()`'s
//! `timeZone`), so on a device `localeSettings()` names it too.
//! `resolvedOptions().timeZone` gives the name and a `timeZone` naming it
//! is local time; a `TZ` holding a POSIX rule
//! (`CET-1CEST,M3.5.0,M10.5.0/3`) is named by its text, so its daylight
//! saving time stays. A test's zone
//! (`open({ localeSettings: { timeZone } })`) names the device's zone
//! without moving local time, so `Intl` keeps naming the machine's. Other
//! named zones (`America/New_York`) are those the app ships (nsh.json
//! `timeZones`: their rules from the IANA database, `zone.rs`), registered
//! with the languages ([`add_zones`]); their short names are the
//! database's abbreviations (`EST`), their long names the English ones for
//! North American zones (`Eastern Standard Time`), else the offset
//! (`GMT+10:30`, `GMT+05:30`). `Intl.supportedValuesOf("timeZone")` lists the
//! named zones the app ships. TypeScript declares all of it in its
//! ECMAScript library (`lib.es2023`), so `globals.d.ts` does not.
//!
//! `Intl.Collator` and `String.prototype.localeCompare` compare strings as
//! the language sorts them (`collate.rs`: accents and case on their own
//! levels, the language's own letters, `numeric`), without the Unicode
//! Collation Algorithm's tables.
//!
//! Not there: `DisplayNames`, `Segmenter`,
//! `Intl.Locale`; named time
//! zones the app does not ship, long zone names of languages other than
//! English;
//! calendars other than the Gregorian, `NumberFormat`'s `numberingSystem`
//! option (the tag's extension is honored),
//! `currencySign: "accounting"` (written as `standard`) and currency names
//! (written as codes). The constructors need `new`.

mod collate;
mod date;
mod list;
mod locale;
mod number;
mod numbering;
mod plural;
mod relative;
mod zone;

use std::ffi::c_int;

pub(crate) use locale::Languages;
use locale::Locale;
#[cfg(not(target_arch = "wasm32"))]
use nsh_core::platform::TimeZone;
use rquickjs::qjs;
pub(crate) use zone::Zones;

use super::{
    Class, Key, Object, Spec, data, instance,
    js::{self, Ctx, R, Raw, V, native, trace},
};

/// A piece of a formatted value (`formatToParts`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Part {
    pub(crate) kind: &'static str,
    pub(crate) value: String,
}

fn join(parts: &[Part]) -> String {
    parts.iter().map(|p| p.value.as_str()).collect()
}

fn parts_array(cx: Ctx, parts: &[Part]) -> R<V> {
    let mut items = Vec::with_capacity(parts.len());
    for part in parts {
        let o = js::new_object(cx)?;
        js::define(cx, o.raw(), "type", js::string(cx, part.kind)?, true)?;
        js::define(cx, o.raw(), "value", js::string(cx, &part.value)?, true)?;
        items.push(o);
    }
    js::new_array(cx, items)
}

// --- Arguments ------------------------------------------------------------

/// The requested locales: `undefined`, a tag or a list of them.
fn requested(cx: Ctx, locales: Raw) -> R<Vec<String>> {
    if js::is_undefined(locales) {
        return Ok(Vec::new());
    }
    let tags = if !js::is_object(locales) {
        vec![js::to_string(cx, locales)?]
    } else {
        let length = js::to_number(cx, js::get(cx, locales, "length")?.raw())?;
        let mut tags = Vec::new();
        for i in 0..(length.max(0.0) as usize).min(64) {
            let item = js::get(cx, locales, &i.to_string())?;
            tags.push(js::to_string(cx, item.raw())?);
        }
        tags
    };
    let mut out = Vec::with_capacity(tags.len());
    for tag in tags {
        let Some(t) = nsh_core::platform::Locale::parse(&tag) else {
            return Err(js::range_error(
                cx,
                &format!("Incorrect locale information provided: {tag}"),
            ));
        };
        // A calendar this formats and a numbering system the tag asks for
        // stay in the canonical tag (keywords in order), as browsers keep
        // them in `getCanonicalLocales` and `supportedLocalesOf`.
        let calendar = locale::unicode_keyword(&tag, "ca")
            .and_then(locale::Calendar::named)
            .map(|c| format!("ca-{}", c.name()));
        let system =
            locale::numbering_keyword(&tag).map(|s| format!("nu-{}", s.to_ascii_lowercase()));
        let keywords: Vec<String> = calendar.into_iter().chain(system).collect();
        let canonical = if keywords.is_empty() {
            t.as_str().to_owned()
        } else {
            format!("{}-u-{}", t.as_str(), keywords.join("-"))
        };
        if !out.contains(&canonical) {
            out.push(canonical);
        }
    }
    Ok(out)
}

fn resolve(cx: Ctx, locales: Raw) -> R<Locale> {
    let requested = requested(cx, locales)?;
    let default = crate::env::locale(cx);
    Ok(super::web(cx)
        .languages
        .resolve(&requested, default.as_str()))
}

/// Registers the language data the app ships, by language (`"de"`).
pub(crate) fn add_languages(cx: Ctx, languages: serde_json::Map<String, serde_json::Value>) {
    super::web(cx).languages.add(languages);
}

/// Registers the named time zones the app ships (`nsh_i18n::zones`' data).
pub(crate) fn add_zones(cx: Ctx, zones: Vec<serde_json::Value>) {
    super::web(cx).zones.add(zones);
}

/// The options object (`undefined`: none).
fn options(cx: Ctx, options: Raw) -> R<Option<V>> {
    if js::is_undefined(options) {
        return Ok(None);
    }
    if !js::is_object(options) {
        if js::is_nullish(options) {
            return Err(js::type_error(cx, "options must be an object"));
        }
        return Ok(None);
    }
    Ok(Some(V::dup(cx, options)))
}

fn get(cx: Ctx, options: &Option<V>, key: &str) -> R<V> {
    match options {
        Some(o) => js::get(cx, o.raw(), key),
        None => Ok(V::undefined()),
    }
}

/// A string option, one of `allowed`.
fn string_option(
    cx: Ctx,
    o: &Option<V>,
    key: &str,
    allowed: &[&'static str],
) -> R<Option<&'static str>> {
    let v = get(cx, o, key)?;
    if v.is_undefined() {
        return Ok(None);
    }
    let s = js::to_string(cx, v.raw())?;
    allowed
        .iter()
        .find(|a| **a == s)
        .copied()
        .map(Some)
        .ok_or_else(|| js::range_error(cx, &format!("Value {s} out of range for option {key}")))
}

fn number_option(cx: Ctx, o: &Option<V>, key: &str, min: u8, max: u8) -> R<Option<u8>> {
    let v = get(cx, o, key)?;
    if v.is_undefined() {
        return Ok(None);
    }
    let n = js::to_number(cx, v.raw())?;
    if n.is_nan() || n < f64::from(min) || n > f64::from(max) {
        return Err(js::range_error(
            cx,
            &format!("{key} value is out of range."),
        ));
    }
    Ok(Some(n.floor() as u8))
}

fn bool_option(cx: Ctx, o: &Option<V>, key: &str) -> R<Option<bool>> {
    let v = get(cx, o, key)?;
    Ok((!v.is_undefined()).then(|| js::to_bool(cx, v.raw())))
}

// --- NumberFormat -----------------------------------------------------------

fn number_format(cx: Ctx, options: Raw) -> R<number::Format> {
    use number::{
        CurrencyDisplay, Format, Grouping, Notation, Rounding, SignDisplay, Style, UnitDisplay,
    };
    let o = self::options(cx, options)?;
    let style = string_option(cx, &o, "style", &["decimal", "percent", "currency", "unit"])?;
    let currency = get(cx, &o, "currency")?;
    let currency = if currency.is_undefined() {
        None
    } else {
        let code = js::to_string(cx, currency.raw())?;
        if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_alphabetic()) {
            return Err(js::range_error(
                cx,
                &format!("Invalid currency code : {code}"),
            ));
        }
        Some(code.to_ascii_uppercase())
    };
    let currency_display = string_option(
        cx,
        &o,
        "currencyDisplay",
        &["code", "symbol", "narrowSymbol", "name"],
    )?;
    string_option(cx, &o, "currencySign", &["standard", "accounting"])?;
    let unit = get(cx, &o, "unit")?;
    let unit = if unit.is_undefined() {
        None
    } else {
        let unit = js::to_string(cx, unit.raw())?;
        if !number::known_unit(&unit) {
            return Err(js::range_error(
                cx,
                &format!("Invalid unit argument for Intl.NumberFormat() '{unit}'"),
            ));
        }
        Some(unit)
    };
    let unit_display = string_option(cx, &o, "unitDisplay", &["short", "narrow", "long"])?;
    let style = match style.unwrap_or("decimal") {
        "percent" => Style::Percent,
        "currency" => Style::Currency {
            code: currency.ok_or_else(|| {
                js::type_error(cx, "Currency code is required with currency style.")
            })?,
            display: match currency_display {
                Some("code") => CurrencyDisplay::Code,
                Some("narrowSymbol") => CurrencyDisplay::NarrowSymbol,
                Some("name") => CurrencyDisplay::Name,
                _ => CurrencyDisplay::Symbol,
            },
        },
        "unit" => Style::Unit {
            unit: unit.ok_or_else(|| js::type_error(cx, "Unit is required with unit style."))?,
            display: match unit_display {
                Some("narrow") => UnitDisplay::Narrow,
                Some("long") => UnitDisplay::Long,
                _ => UnitDisplay::Short,
            },
        },
        _ => Style::Decimal,
    };
    let notation = string_option(
        cx,
        &o,
        "notation",
        &["standard", "scientific", "engineering", "compact"],
    )?;
    // Read in the order of the specification (getters observe it).
    let min_integer = number_option(cx, &o, "minimumIntegerDigits", 1, 21)?.unwrap_or(1);
    let mnfd = number_option(cx, &o, "minimumFractionDigits", 0, 100)?;
    let mxfd = number_option(cx, &o, "maximumFractionDigits", 0, 100)?;
    let mnsd = number_option(cx, &o, "minimumSignificantDigits", 1, 21)?;
    let mxsd = number_option(cx, &o, "maximumSignificantDigits", 1, 21)?;
    let priority = string_option(
        cx,
        &o,
        "roundingPriority",
        &["auto", "morePrecision", "lessPrecision"],
    )?
    .unwrap_or("auto");
    let trailing = string_option(cx, &o, "trailingZeroDisplay", &["auto", "stripIfInteger"])?;
    let compact_display = string_option(cx, &o, "compactDisplay", &["short", "long"])?;
    let notation = match notation.unwrap_or("standard") {
        "scientific" => Notation::Scientific,
        "engineering" => Notation::Engineering,
        "compact" => Notation::Compact {
            long: compact_display == Some("long"),
        },
        _ => Notation::Standard,
    };
    let compact = matches!(notation, Notation::Compact { .. });
    let (fraction_min, fraction_max) = match &style {
        Style::Currency { code, .. } if !compact => {
            let digits = number::currency_digits(code);
            (digits, digits)
        }
        Style::Percent => (0, 0),
        _ if compact => (0, 0),
        _ => (0, 3),
    };
    let has_sd = mnsd.is_some() || mxsd.is_some();
    let has_fd = mnfd.is_some() || mxfd.is_some();
    let need_sd = priority != "auto" || has_sd;
    let need_fd = priority != "auto" || !(has_sd || (!has_fd && compact));
    let (min_sig, max_sig) = (mnsd.unwrap_or(1), mxsd.unwrap_or(21));
    if need_sd && min_sig > max_sig {
        return Err(js::range_error(
            cx,
            "maximumSignificantDigits value is out of range.",
        ));
    }
    let (min_frac, max_frac) = match (mnfd, mxfd) {
        _ if !has_fd => (fraction_min, fraction_max),
        (Some(min), Some(max)) if min > max => {
            return Err(js::range_error(
                cx,
                "maximumFractionDigits value is out of range.",
            ));
        }
        (Some(min), Some(max)) => (min, max),
        (Some(min), None) => (min, fraction_max.max(min)),
        (None, Some(max)) => (fraction_min.min(max), max),
        (None, None) => (fraction_min, fraction_max),
    };
    let rounding = match (need_sd, need_fd) {
        (true, false) => Rounding::Significant {
            min: min_sig,
            max: max_sig,
        },
        (false, true) => Rounding::Fraction {
            min: min_frac,
            max: max_frac,
        },
        // Compact's default: two significant digits for small numbers.
        (false, false) => Rounding::Both {
            min_fraction: 0,
            max_fraction: 0,
            min_significant: 1,
            max_significant: 2,
            more: true,
        },
        (true, true) => Rounding::Both {
            min_fraction: min_frac,
            max_fraction: max_frac,
            min_significant: min_sig,
            max_significant: max_sig,
            more: priority != "lessPrecision",
        },
    };
    // ECMA-402 GetBooleanOrStringNumberFormatOption: undefined -> default,
    // boolean true -> "always", any falsy value -> false, then ToString with
    // "true"/"false" falling back to the notation default.
    let default_grouping = if compact {
        Grouping::Min2
    } else {
        Grouping::Auto
    };
    let grouping = get(cx, &o, "useGrouping")?;
    let grouping = if grouping.is_undefined() {
        default_grouping
    // SAFETY: an inline tag read.
    } else if unsafe { qjs::JS_VALUE_GET_TAG(grouping.raw()) } == qjs::JS_TAG_BOOL
        && js::to_bool(cx, grouping.raw())
    {
        Grouping::Always
    } else if !js::to_bool(cx, grouping.raw()) {
        Grouping::Off
    } else {
        match js::to_string(cx, grouping.raw())?.as_str() {
            "always" => Grouping::Always,
            "min2" => Grouping::Min2,
            "auto" => Grouping::Auto,
            "true" | "false" => default_grouping,
            other => {
                return Err(js::range_error(
                    cx,
                    &format!("Value {other} out of range for option useGrouping"),
                ));
            }
        }
    };
    let sign = match string_option(
        cx,
        &o,
        "signDisplay",
        &["auto", "never", "always", "exceptZero", "negative"],
    )? {
        Some("never") => SignDisplay::Never,
        Some("always") => SignDisplay::Always,
        Some("exceptZero") => SignDisplay::ExceptZero,
        Some("negative") => SignDisplay::Negative,
        _ => SignDisplay::Auto,
    };
    Ok(Format {
        style,
        notation,
        sign,
        grouping,
        min_integer,
        rounding,
        strip_if_integer: trailing == Some("stripIfInteger"),
    })
}

/// The number `v` stands for: a BigInt or a decimal string exactly, else
/// `ToNumber`.
fn number_value(cx: Ctx, v: Raw) -> R<number::Value> {
    // SAFETY: inline tag reads.
    if unsafe { qjs::JS_IsBigInt(v) || qjs::JS_IsString(v) } {
        let text = js::to_string(cx, v)?;
        return Ok(number::Value::parse(&text).unwrap_or(number::Value::Nan));
    }
    Ok(number::Value::from_f64(js::to_number(cx, v)?))
}

struct NumberFormat {
    locale: Locale,
    format: number::Format,
    /// `format`, bound to the object (made on first read).
    bound: Option<V>,
}

trace!(NumberFormat { bound });

impl Object for NumberFormat {}

fn format_number(cx: Ctx, this: Raw, value: Raw) -> R<Vec<Part>> {
    let (locale, format) = {
        let nf = data::<NumberFormat>(cx, this, "NumberFormat")?;
        (nf.locale.clone(), nf.format.clone())
    };
    let value = number_value(cx, value)?;
    Ok(number::format(&value, &format, &locale.numbers))
}

native!(
    fn number_format_constructor(cx, this, args) {
        let locale = resolve(cx, args.get(0))?;
        let format = number_format(cx, args.get(1))?;
        instance(cx, this, Class::NumberFormat, NumberFormat { locale, format, bound: None })
    }
);

native!(
    fn number_format_format(cx, this, args) {
        if let Some(bound) = &data::<NumberFormat>(cx, this, "NumberFormat")?.bound {
            return Ok(bound.clone_ref());
        }
        let f = js::closure(cx, vec![V::dup(cx, this)], |cx, captures, args| {
            let parts = format_number(cx, captures[0].raw(), args.get(0))?;
            js::string(cx, &join(&parts))
        })?;
        data::<NumberFormat>(cx, this, "NumberFormat")?.bound = Some(f.clone_ref());
        Ok(f)
    }
);

native!(
    fn number_format_to_parts(cx, this, args) {
        let parts = format_number(cx, this, args.get(0))?;
        parts_array(cx, &parts)
    }
);

native!(
    fn number_format_resolved_options(cx, this, args) {
        use number::{CurrencyDisplay, Grouping, Notation, Rounding, SignDisplay, Style, UnitDisplay};
        let (locale, f) = {
            let nf = data::<NumberFormat>(cx, this, "NumberFormat")?;
            (nf.locale.clone(), nf.format.clone())
        };
        let o = js::new_object(cx)?;
        let set = |key: &str, value: V| js::define(cx, o.raw(), key, value, true);
        let text = |s: &str| js::string(cx, s);
        set("locale", text(&locale.name)?)?;
        set(
            "numberingSystem",
            text(locale.numbers.numbering.system.as_str())?,
        )?;
        match &f.style {
            Style::Decimal => set("style", text("decimal")?)?,
            Style::Percent => set("style", text("percent")?)?,
            Style::Currency { code, display } => {
                set("style", text("currency")?)?;
                set("currency", text(code)?)?;
                set("currencyDisplay", text(match display {
                    CurrencyDisplay::Symbol => "symbol",
                    CurrencyDisplay::NarrowSymbol => "narrowSymbol",
                    CurrencyDisplay::Code => "code",
                    CurrencyDisplay::Name => "name",
                })?)?;
                set("currencySign", text("standard")?)?;
            }
            Style::Unit { unit, display } => {
                set("style", text("unit")?)?;
                set("unit", text(unit)?)?;
                set("unitDisplay", text(match display {
                    UnitDisplay::Short => "short",
                    UnitDisplay::Narrow => "narrow",
                    UnitDisplay::Long => "long",
                })?)?;
            }
        }
        set("minimumIntegerDigits", V::num(f64::from(f.min_integer)))?;
        let (fraction, significant, priority) = match f.rounding {
            Rounding::Fraction { min, max } => (Some((min, max)), None, "auto"),
            Rounding::Significant { min, max } => (None, Some((min, max)), "auto"),
            Rounding::Both { min_fraction, max_fraction, min_significant, max_significant, more } => (
                Some((min_fraction, max_fraction)),
                Some((min_significant, max_significant)),
                if more { "morePrecision" } else { "lessPrecision" },
            ),
        };
        if let Some((min, max)) = fraction {
            set("minimumFractionDigits", V::num(f64::from(min)))?;
            set("maximumFractionDigits", V::num(f64::from(max)))?;
        }
        if let Some((min, max)) = significant {
            set("minimumSignificantDigits", V::num(f64::from(min)))?;
            set("maximumSignificantDigits", V::num(f64::from(max)))?;
        }
        set("useGrouping", match f.grouping {
            Grouping::Off => V::bool(false),
            Grouping::Always => text("always")?,
            Grouping::Auto => text("auto")?,
            Grouping::Min2 => text("min2")?,
        })?;
        let (notation, compact) = match f.notation {
            Notation::Standard => ("standard", None),
            Notation::Scientific => ("scientific", None),
            Notation::Engineering => ("engineering", None),
            Notation::Compact { long } => ("compact", Some(if long { "long" } else { "short" })),
        };
        set("notation", text(notation)?)?;
        if let Some(display) = compact {
            set("compactDisplay", text(display)?)?;
        }
        set("signDisplay", text(match f.sign {
            SignDisplay::Auto => "auto",
            SignDisplay::Never => "never",
            SignDisplay::Always => "always",
            SignDisplay::ExceptZero => "exceptZero",
            SignDisplay::Negative => "negative",
        })?)?;
        set("roundingIncrement", V::num(1.0))?;
        set("roundingMode", text("halfExpand")?)?;
        set("roundingPriority", text(priority)?)?;
        set("trailingZeroDisplay", text(if f.strip_if_integer { "stripIfInteger" } else { "auto" })?)?;
        Ok(o)
    }
);

native!(
    /// `supportedLocalesOf` of the classes: the requested tags with data.
    fn supported_locales_of(cx, this, args) {
        let tags = requested(cx, args.get(0))?;
        let mut items = Vec::new();
        let tags: Vec<String> = {
            let languages = &super::web(cx).languages;
            tags.into_iter().filter(|t| languages.supported(t)).collect()
        };
        for tag in &tags {
            items.push(js::string(cx, tag)?);
        }
        js::new_array(cx, items)
    }
);

native!(
    fn get_canonical_locales(cx, this, args) {
        let mut items = Vec::new();
        for tag in requested(cx, args.get(0))? {
            items.push(js::string(cx, &tag)?);
        }
        js::new_array(cx, items)
    }
);

native!(
    /// `Intl.supportedValuesOf`: the named zones the app ships, sorted.
    fn supported_values_of(cx, this, args) {
        let key = js::to_string(cx, args.get(0))?;
        if key != "timeZone" {
            return Err(js::range_error(cx, &format!("Invalid key: {key}")));
        }
        let names = {
            let mut names: Vec<String> = super::web(cx).zones.names().map(str::to_owned).collect();
            names.sort_unstable();
            names
        };
        let mut items = Vec::with_capacity(names.len());
        for name in &names {
            items.push(js::string(cx, name)?);
        }
        js::new_array(cx, items)
    }
);

// --- ListFormat -------------------------------------------------------------

fn list_format(cx: Ctx, options: Raw) -> R<list::Format> {
    use list::{Format, Style, Type};
    let o = self::options(cx, options)?;
    let kind = match string_option(cx, &o, "type", &["conjunction", "disjunction", "unit"])? {
        Some("disjunction") => Type::Disjunction,
        Some("unit") => Type::Unit,
        _ => Type::Conjunction,
    };
    let style = match string_option(cx, &o, "style", &["long", "short", "narrow"])? {
        Some("short") => Style::Short,
        Some("narrow") => Style::Narrow,
        _ => Style::Long,
    };
    Ok(Format { kind, style })
}

/// The items of `list`: `undefined` (empty) or an iterable whose items are
/// string primitives (ECMA-402's `StringListFromIterable`).
fn list_items(cx: Ctx, list: Raw) -> R<Vec<String>> {
    if js::is_undefined(list) {
        return Ok(Vec::new());
    }
    let mut items = Vec::new();
    // `for_each` resolves `Symbol.iterator` via prototype lookup (so string
    // primitives iterate by code point) and runs `IteratorClose` on error.
    js::for_each(cx, list, |item| {
        // SAFETY: an inline tag check.
        if !unsafe { qjs::JS_IsString(item.raw()) } {
            return Err(js::type_error(cx, "List items must be strings"));
        }
        items.push(js::to_string(cx, item.raw())?);
        Ok(())
    })?;
    Ok(items)
}

struct ListFormat {
    locale: Locale,
    format: list::Format,
    /// `format`, bound to the object (made on first read).
    bound: Option<V>,
}

trace!(ListFormat { bound });

impl Object for ListFormat {}

fn format_list(cx: Ctx, this: Raw, value: Raw) -> R<Vec<Part>> {
    let (locale, format) = {
        let lf = data::<ListFormat>(cx, this, "ListFormat")?;
        (lf.locale.clone(), lf.format)
    };
    let items = list_items(cx, value)?;
    Ok(list::format(&items, &format, &locale.lists))
}

native!(
    fn list_format_constructor(cx, this, args) {
        let locale = resolve(cx, args.get(0))?;
        let format = list_format(cx, args.get(1))?;
        instance(cx, this, Class::ListFormat, ListFormat { locale, format, bound: None })
    }
);

native!(
    fn list_format_format(cx, this, args) {
        if let Some(bound) = &data::<ListFormat>(cx, this, "ListFormat")?.bound {
            return Ok(bound.clone_ref());
        }
        let f = js::closure(cx, vec![V::dup(cx, this)], |cx, captures, args| {
            let parts = format_list(cx, captures[0].raw(), args.get(0))?;
            js::string(cx, &join(&parts))
        })?;
        data::<ListFormat>(cx, this, "ListFormat")?.bound = Some(f.clone_ref());
        Ok(f)
    }
);

native!(
    fn list_format_to_parts(cx, this, args) {
        let parts = format_list(cx, this, args.get(0))?;
        parts_array(cx, &parts)
    }
);

native!(
    fn list_format_resolved_options(cx, this, args) {
        use list::{Style, Type};
        let (locale, f) = {
            let lf = data::<ListFormat>(cx, this, "ListFormat")?;
            (lf.locale.clone(), lf.format)
        };
        let o = js::new_object(cx)?;
        let set = |key: &str, value: V| js::define(cx, o.raw(), key, value, true);
        let text = |s: &str| js::string(cx, s);
        set("locale", text(locale.tag.as_str())?)?;
        set(
            "type",
            text(match f.kind {
                Type::Conjunction => "conjunction",
                Type::Disjunction => "disjunction",
                Type::Unit => "unit",
            })?,
        )?;
        set(
            "style",
            text(match f.style {
                Style::Long => "long",
                Style::Short => "short",
                Style::Narrow => "narrow",
            })?,
        )?;
        Ok(o)
    }
);

// --- RelativeTimeFormat ----------------------------------------------------

fn relative_time_format(cx: Ctx, options: Raw) -> R<relative::Format> {
    use relative::{Format, Numeric, Style};
    let o = self::options(cx, options)?;
    let style = match string_option(cx, &o, "style", &["long", "short", "narrow"])? {
        Some("short") => Style::Short,
        Some("narrow") => Style::Narrow,
        _ => Style::Long,
    };
    let numeric = match string_option(cx, &o, "numeric", &["always", "auto"])? {
        Some("auto") => Numeric::Auto,
        _ => Numeric::Always,
    };
    Ok(Format { style, numeric })
}

/// The finite number a relative time counts.
fn relative_time_value(cx: Ctx, value: Raw) -> R<f64> {
    let value = js::to_number(cx, value)?;
    if !value.is_finite() {
        return Err(js::range_error(cx, "Value must be finite"));
    }
    Ok(value)
}

fn relative_time_unit(cx: Ctx, unit: Raw) -> R<relative::Unit> {
    let unit = js::to_string(cx, unit)?;
    relative::Unit::parse(&unit).ok_or_else(|| {
        js::range_error(
            cx,
            &format!("Invalid unit argument for Intl.RelativeTimeFormat() '{unit}'"),
        )
    })
}

struct RelativeTimeFormat {
    locale: Locale,
    format: relative::Format,
    /// `format`, bound to the object (made on first read).
    bound: Option<V>,
}

trace!(RelativeTimeFormat { bound });

impl Object for RelativeTimeFormat {}

fn format_relative(cx: Ctx, this: Raw, value: Raw, unit: Raw) -> R<(Vec<Part>, &'static str)> {
    let (locale, format) = {
        let rtf = data::<RelativeTimeFormat>(cx, this, "RelativeTimeFormat")?;
        (rtf.locale.clone(), rtf.format)
    };
    let value = relative_time_value(cx, value)?;
    let unit = relative_time_unit(cx, unit)?;
    Ok((relative::format(value, unit, &format, &locale), unit.name()))
}

fn relative_parts_array(cx: Ctx, parts: &[Part], unit: &str) -> R<V> {
    let mut items = Vec::with_capacity(parts.len());
    for part in parts {
        let o = js::new_object(cx)?;
        js::define(cx, o.raw(), "type", js::string(cx, part.kind)?, true)?;
        js::define(cx, o.raw(), "value", js::string(cx, &part.value)?, true)?;
        if part.kind != "literal" {
            js::define(cx, o.raw(), "unit", js::string(cx, unit)?, true)?;
        }
        items.push(o);
    }
    js::new_array(cx, items)
}

native!(
    fn relative_time_format_constructor(cx, this, args) {
        let locale = resolve(cx, args.get(0))?;
        let format = relative_time_format(cx, args.get(1))?;
        instance(cx, this, Class::RelativeTimeFormat, RelativeTimeFormat { locale, format, bound: None })
    }
);

native!(
    fn relative_time_format_format(cx, this, args) {
        if let Some(bound) = &data::<RelativeTimeFormat>(cx, this, "RelativeTimeFormat")?.bound {
            return Ok(bound.clone_ref());
        }
        let f = js::closure(cx, vec![V::dup(cx, this)], |cx, captures, args| {
            let (parts, _) = format_relative(cx, captures[0].raw(), args.get(0), args.get(1))?;
            js::string(cx, &join(&parts))
        })?;
        data::<RelativeTimeFormat>(cx, this, "RelativeTimeFormat")?.bound = Some(f.clone_ref());
        Ok(f)
    }
);

native!(
    fn relative_time_format_to_parts(cx, this, args) {
        let (parts, unit) = format_relative(cx, this, args.get(0), args.get(1))?;
        relative_parts_array(cx, &parts, unit)
    }
);

native!(
    fn relative_time_format_resolved_options(cx, this, args) {
        let (locale, format) = {
            let rtf = data::<RelativeTimeFormat>(cx, this, "RelativeTimeFormat")?;
            (rtf.locale.clone(), rtf.format)
        };
        let o = js::new_object(cx)?;
        let set = |key: &str, value: V| js::define(cx, o.raw(), key, value, true);
        let text = |s: &str| js::string(cx, s);
        set("locale", text(&locale.name)?)?;
        set("style", text(format.style.name())?)?;
        set("numeric", text(format.numeric.name())?)?;
        set(
            "numberingSystem",
            text(locale.numbers.numbering.system.as_str())?,
        )?;
        Ok(o)
    }
);

// --- DateTimeFormat ---------------------------------------------------------

/// Which component group must be present before defaults apply
/// (ECMA-402's `ToDateTimeOptions` `required` parameter).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Required {
    Any,
    Date,
    Time,
}

/// Which fields a format without any required component gets
/// (ECMA-402's `ToDateTimeOptions` `defaults` parameter).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Defaults {
    Date,
    Time,
    All,
}

/// The local time zone's name: the zone local times are computed in
/// (`Date`'s, and so these formats'), so that a `timeZone` naming it
/// formats as local time does. The system's as the C library computing
/// them reads it ([`system_zone`]); where that is out of its sight
/// (Windows, Android), the platform's report of the same setting
/// ([`reported_zone_name`]); `None` for a zone without a name, where
/// `resolvedOptions()` reports the current offset instead, local time
/// only in the half of the year it was taken from.
fn local_zone_name(cx: Ctx) -> R<Option<String>> {
    match system_zone() {
        SystemZone::Named(name) => Ok(Some(name)),
        SystemZone::Unnamed => Ok(None),
        SystemZone::Unknown => reported_zone_name(cx),
    }
}

/// What the system tells of the zone local times are computed in.
#[derive(Debug, PartialEq)]
enum SystemZone {
    /// The zone's name (`Europe/Berlin`, `GMT`), or the `TZ` local times
    /// follow by its own text (`CET-1CEST,M3.5.0,M10.5.0/3`): a POSIX rule
    /// names no zone, but a `timeZone` naming it is local time, its
    /// daylight saving time included, which no offset would be.
    Named(String),
    /// A zone without a name: a `TZ` of nothing but its `:`.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    Unnamed,
    /// Nothing: the C library reads the system's setting itself (Windows,
    /// Android).
    Unknown,
}

/// The system's time zone: the zone `TZ` names, as the C library that
/// computes `Date`'s local times reads it, else the zone `/etc/localtime`
/// links to (`/var/db/timezone/zoneinfo/Europe/Berlin`).
#[cfg(not(target_arch = "wasm32"))]
fn system_zone() -> SystemZone {
    system_zone_of(std::env::var("TZ").ok().as_deref(), || {
        std::fs::read_link("/etc/localtime")
            .ok()
            .and_then(|target| TimeZone::parse(&target.to_string_lossy()))
    })
}

/// The zone `TZ` (`tz`, `None` when unset) names, read as the Linux and
/// GPUI backends read it for `localeSettings()` ([`TimeZone::posix`]), else the
/// system's (`system`, asked only then). A `TZ` naming no zone but the
/// system's own file (`:/etc/localtime`) is named by its text: a POSIX
/// rule (`JST-9`), which the C library follows, or what it cannot read,
/// which it takes for UTC.
#[cfg(not(target_arch = "wasm32"))]
fn system_zone_of(tz: Option<&str>, system: impl FnOnce() -> Option<TimeZone>) -> SystemZone {
    let mut asked = false;
    let mut known = true;
    let zone = TimeZone::posix(tz, || {
        asked = true;
        let zone = system();
        known = zone.is_some();
        zone
    });
    let text = tz.map(|tz| {
        let tz = tz.trim();
        tz.strip_prefix(':').unwrap_or(tz)
    });
    if let Some(text) = text.filter(|text| asked && *text != "/etc/localtime") {
        if text.is_empty() {
            SystemZone::Unnamed
        } else {
            SystemZone::Named(text.to_owned())
        }
    } else if known {
        SystemZone::Named(zone.as_str().to_owned())
    } else {
        SystemZone::Unknown
    }
}

/// The system's time zone: the browser's
/// (`Intl.DateTimeFormat().resolvedOptions().timeZone`, the web runtime's
/// `nsh.time_zone` import).
#[cfg(target_arch = "wasm32")]
fn system_zone() -> SystemZone {
    #[link(wasm_import_module = "nsh")]
    unsafe extern "C" {
        /// Writes the name's UTF-8 into `buf` if it fits in `cap` bytes;
        /// returns its length.
        fn time_zone(buf: *mut u8, cap: usize) -> usize;
    }
    let mut buf = [0u8; 64];
    // SAFETY: JS writes at most `buf.len()` bytes into it.
    let len = unsafe { time_zone(buf.as_mut_ptr(), buf.len()) };
    match buf
        .get(..len)
        .and_then(|name| std::str::from_utf8(name).ok())
    {
        Some(name) if !name.is_empty() => SystemZone::Named(name.to_owned()),
        _ => SystemZone::Unknown,
    }
}

/// The device's zone as the platform reports it (`LocaleSettings::time_zone`,
/// `localeSettings()`), where it can be local time's ([`may_be_local`]): a
/// test's zone (`open({ localeSettings: { timeZone } })`) names the device's zone without
/// moving local time. `None` before the platform reports one.
fn reported_zone_name(cx: Ctx) -> R<Option<String>> {
    const HALF_A_YEAR_MS: f64 = 182.0 * 86_400_000.0;
    let Some(zone) = crate::env::time_zone(cx) else {
        return Ok(None);
    };
    let now = time_value(cx, js::UNDEFINED)?;
    let offsets = [
        local_offset(cx, now)?,
        local_offset(cx, now + HALF_A_YEAR_MS)?,
    ];
    Ok(may_be_local(zone.as_str(), offsets).then(|| zone.as_str().to_owned()))
}

/// Whether the zone `name` can be the one local times are in, whose
/// offsets half a year apart are `offsets`: a zone of one offset (`UTC`,
/// `+08:00`: [`fixed_zone`]) where both are that offset, any other zone
/// (`Europe/Berlin`) always, its offsets being a zone database's.
fn may_be_local(name: &str, offsets: [i32; 2]) -> bool {
    let minutes = match fixed_zone(name) {
        Some(date::Zone::Offset(minutes)) => minutes,
        Some(_) => 0,
        None => return true,
    };
    offsets.iter().all(|offset| *offset == minutes)
}

/// The zone of one offset a `timeZone` names: UTC by one of its names, or
/// an offset (`+08:00`); `None` for any other zone's name.
fn fixed_zone(name: &str) -> Option<date::Zone> {
    let upper = name.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "UTC" | "ETC/UTC" | "GMT" | "ETC/GMT" | "Z" | "ETC/UCT" | "UCT"
    ) {
        return Some(date::Zone::Utc);
    }
    parse_offset(name).map(date::Zone::Offset)
}

/// An offset time zone (`+08:00`, `-0530`, `+08`, or with U+2212 `−`) in minutes east.
fn parse_offset(zone: &str) -> Option<i32> {
    let (sign, rest) = if let Some(rest) = zone.strip_prefix('+') {
        (1, rest)
    } else {
        (-1, zone.strip_prefix(['-', '\u{2212}'])?)
    };
    let (h1, h2, m1, m2) = match *rest.as_bytes() {
        [h1, h2] => (h1, h2, b'0', b'0'),
        [h1, h2, m1, m2] | [h1, h2, b':', m1, m2] => (h1, h2, m1, m2),
        _ => return None,
    };
    let pair = |a: u8, b: u8| match (a, b) {
        (b'0'..=b'9', b'0'..=b'9') => Some(i32::from(a - b'0') * 10 + i32::from(b - b'0')),
        _ => None,
    };
    let hours = pair(h1, h2)?;
    let minutes = pair(m1, m2)?;
    (hours < 24 && minutes < 60).then_some(sign * (hours * 60 + minutes))
}

fn zone_option(cx: Ctx, o: &Option<V>) -> R<date::Zone> {
    let v = get(cx, o, "timeZone")?;
    if v.is_undefined() {
        return Ok(date::Zone::Local);
    }
    let name = js::to_string(cx, v.raw())?;
    if let Some(zone) = fixed_zone(&name) {
        return Ok(zone);
    }
    if local_zone_name(cx)?.is_some_and(|local| local.eq_ignore_ascii_case(&name)) {
        return Ok(date::Zone::Local);
    }
    if let Some(index) = super::web(cx).zones.find(&name) {
        return Ok(date::Zone::Named(index));
    }
    Err(js::range_error(
        cx,
        &format!(
            "Invalid time zone specified: {name} (nsh knows the device's zone, UTC, offsets such as +08:00 and the zones nsh.json's timeZones lists)"
        ),
    ))
}

/// `dateStyle` and `timeStyle` (`""`: not set).
type Styles = (&'static str, &'static str);

/// The fields, the zone and the styles (made into fields for a locale by
/// [`styled`]) of the options.
fn date_format(
    cx: Ctx,
    options: Raw,
    required: Required,
    defaults: Defaults,
) -> R<(date::Format, date::Zone, Option<Styles>)> {
    use date::{Format, HourCycle, Month, Num, Text, ZoneName};
    let o = self::options(cx, options)?;
    let text = |s: Option<&str>| match s {
        Some("long") => Some(Text::Long),
        Some("short") => Some(Text::Short),
        Some("narrow") => Some(Text::Narrow),
        _ => None,
    };
    let num = |s: Option<&str>| match s {
        Some("numeric") => Some(Num::Numeric),
        Some("2-digit") => Some(Num::TwoDigit),
        _ => None,
    };
    const NUMS: &[&str] = &["2-digit", "numeric"];
    let calendar = calendar_option(cx, &o)?;
    let hour12 = bool_option(cx, &o, "hour12")?;
    let hour_cycle = string_option(cx, &o, "hourCycle", &["h11", "h12", "h23", "h24"])?;
    let zone = zone_option(cx, &o)?;
    let weekday = text(string_option(
        cx,
        &o,
        "weekday",
        &["narrow", "short", "long"],
    )?);
    let era = string_option(cx, &o, "era", &["narrow", "short", "long"])?;
    let year = num(string_option(cx, &o, "year", NUMS)?);
    let month = match string_option(
        cx,
        &o,
        "month",
        &["2-digit", "numeric", "narrow", "short", "long"],
    )? {
        Some("numeric") => Some(Month::Num(Num::Numeric)),
        Some("2-digit") => Some(Month::Num(Num::TwoDigit)),
        other => text(other).map(Month::Text),
    };
    let day = num(string_option(cx, &o, "day", NUMS)?);
    let day_period = string_option(cx, &o, "dayPeriod", &["narrow", "short", "long"])?;
    let hour = num(string_option(cx, &o, "hour", NUMS)?);
    let minute = num(string_option(cx, &o, "minute", NUMS)?);
    let second = num(string_option(cx, &o, "second", NUMS)?);
    let fraction = number_option(cx, &o, "fractionalSecondDigits", 1, 3)?.unwrap_or(0);
    let zone_name = match string_option(
        cx,
        &o,
        "timeZoneName",
        &[
            "short",
            "long",
            "shortOffset",
            "longOffset",
            "shortGeneric",
            "longGeneric",
        ],
    )? {
        Some("short") => Some(ZoneName::Short),
        Some("long") => Some(ZoneName::Long),
        Some("shortOffset") => Some(ZoneName::ShortOffset),
        Some("longOffset") => Some(ZoneName::LongOffset),
        Some("shortGeneric") => Some(ZoneName::ShortGeneric),
        Some("longGeneric") => Some(ZoneName::LongGeneric),
        _ => None,
    };
    let style_option = |key: &str, disallowed: bool| -> R<Option<&'static str>> {
        let v = get(cx, &o, key)?;
        if v.is_undefined() {
            return Ok(None);
        }
        if disallowed {
            return Err(js::type_error(cx, &format!("Invalid option : {key}")));
        }
        let s = js::to_string(cx, v.raw())?;
        ["full", "long", "medium", "short"]
            .iter()
            .find(|a| **a == s)
            .copied()
            .map(Some)
            .ok_or_else(|| js::range_error(cx, &format!("Value {s} out of range for option {key}")))
    };
    let date_style = style_option("dateStyle", required == Required::Time)?;
    let time_style = style_option("timeStyle", required == Required::Date)?;
    let hour_cycle = match (hour12, hour_cycle) {
        (Some(true), _) => Some(HourCycle::H12),
        (Some(false), _) => Some(HourCycle::H23),
        (None, Some("h11")) => Some(HourCycle::H11),
        (None, Some("h12")) => Some(HourCycle::H12),
        (None, Some("h23")) => Some(HourCycle::H23),
        (None, Some("h24")) => Some(HourCycle::H24),
        _ => None,
    };
    let mut f = Format {
        weekday,
        year,
        month,
        day,
        hour,
        minute,
        second,
        fraction,
        hour_cycle,
        zone_name,
        calendar,
        date_style: None,
    };
    let any_field = weekday.is_some()
        || era.is_some()
        || year.is_some()
        || month.is_some()
        || day.is_some()
        || day_period.is_some()
        || hour.is_some()
        || minute.is_some()
        || second.is_some()
        || fraction > 0
        || zone_name.is_some();
    if date_style.is_some() || time_style.is_some() {
        if any_field {
            return Err(js::type_error(
                cx,
                "Can't set option dateStyle or timeStyle with other date-time fields",
            ));
        }
        return Ok((
            f,
            zone,
            Some((date_style.unwrap_or(""), time_style.unwrap_or(""))),
        ));
    }
    let has_date = weekday.is_some() || year.is_some() || month.is_some() || day.is_some();
    let has_time = hour.is_some() || minute.is_some() || second.is_some() || fraction > 0;
    let need_defaults = match required {
        Required::Any => !has_date && !has_time,
        Required::Date => !has_date,
        Required::Time => !has_time,
    };
    if need_defaults {
        if defaults != Defaults::Time {
            f.year = Some(Num::Numeric);
            f.month = Some(Month::Num(Num::Numeric));
            f.day = Some(Num::Numeric);
        }
        if defaults != Defaults::Date {
            f.hour = Some(Num::Numeric);
            f.minute = Some(Num::Numeric);
            f.second = Some(Num::Numeric);
        }
    }
    Ok((f, zone, None))
}

/// The `calendar` option: one of the calendars this formats, `None` for
/// another (the language's then, as browsers do with one they lack). A
/// value that is not a calendar's name (`ca` keyword's `type`) throws.
fn calendar_option(cx: Ctx, o: &Option<V>) -> R<Option<locale::Calendar>> {
    let v = get(cx, o, "calendar")?;
    if v.is_undefined() {
        return Ok(None);
    }
    let s = js::to_string(cx, v.raw())?;
    let a_type = !s.is_empty()
        && s.split('-').all(|part| {
            (3..=8).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphanumeric())
        });
    if !a_type {
        return Err(js::range_error(cx, &format!("Invalid calendar : {s}")));
    }
    Ok(locale::Calendar::named(&s))
}

/// The calendar `f` writes in, for `locale`: the `calendar` option, else
/// the tag's `-u-ca-`, where the language can write it, else its own.
fn calendar(f: &mut date::Format, locale: &Locale) {
    f.calendar = Some(locale::Calendar::resolve(
        f.calendar.or(locale.calendar),
        &locale.dates,
    ));
}

/// The fields of `dateStyle` / `timeStyle` for a locale.
fn styled(f: &mut date::Format, (date_style, time_style): Styles, locale: &Locale) {
    use date::{Month, Num, Text};
    f.date_style = (!date_style.is_empty()).then_some(date_style);
    match date_style {
        "short" => {
            f.year = Some(if locale.dates.short_year_2digit {
                Num::TwoDigit
            } else {
                Num::Numeric
            });
            f.month = Some(Month::Num(Num::Numeric));
            f.day = Some(Num::Numeric);
        }
        "medium" | "long" | "full" => {
            f.year = Some(Num::Numeric);
            f.month = Some(Month::Text(if date_style == "medium" {
                Text::Short
            } else {
                Text::Long
            }));
            f.day = Some(Num::Numeric);
            if date_style == "full" {
                f.weekday = Some(Text::Long);
            }
        }
        _ => {}
    }
    if !time_style.is_empty() {
        f.hour = Some(Num::Numeric);
        f.minute = Some(Num::Numeric);
        if time_style != "short" {
            f.second = Some(Num::Numeric);
        }
        f.zone_name = match time_style {
            "long" => Some(date::ZoneName::Short),
            "full" => Some(date::ZoneName::Long),
            _ => None,
        };
    }
}

struct DateTimeFormat {
    locale: Locale,
    format: date::Format,
    zone: date::Zone,
    styles: Option<Styles>,
    bound: Option<V>,
}

trace!(DateTimeFormat { bound });

impl Object for DateTimeFormat {}

/// The offset in minutes east of UTC that the local zone has at `ms`.
fn local_offset(cx: Ctx, ms: f64) -> R<i32> {
    // SAFETY: a new Date of this context.
    let date = V::checked(cx, unsafe { qjs::JS_NewDate(cx, ms) })?;
    let west = js::to_number(
        cx,
        js::invoke(cx, date.raw(), "getTimezoneOffset", &[])?.raw(),
    )?;
    Ok(if west.is_finite() { -(west as i32) } else { 0 })
}

/// The time `v` stands for (`undefined`: now), or a `RangeError`.
fn time_value(cx: Ctx, v: Raw) -> R<f64> {
    let ms = if js::is_undefined(v) {
        // Not std's clock: WebAssembly has none.
        nsh_core::time::unix_ms()
    } else {
        js::to_number(cx, v)?
    };
    if !ms.is_finite() || ms.abs() > 8.64e15 {
        return Err(js::range_error(cx, "Invalid time value"));
    }
    // TimeClip: whole milliseconds, truncated toward zero (not floored).
    Ok(ms.trunc())
}

fn format_date(
    cx: Ctx,
    locale: &Locale,
    f: &date::Format,
    zone: date::Zone,
    ms: f64,
) -> R<Vec<Part>> {
    let (offset, abbr, long) = match zone {
        date::Zone::Local => (local_offset(cx, ms)?, None, None),
        date::Zone::Utc => (0, None, None),
        date::Zone::Offset(minutes) => (minutes, None, None),
        date::Zone::Named(index) => {
            let named = super::web(cx).zones.get(index);
            let (seconds, abbr) = named.at(ms);
            let abbr = writes_abbreviation(locale.tag.as_str(), abbr).then(|| abbr.to_owned());
            let long = abbr
                .as_deref()
                .and_then(|abbr| long_name(&named.name, abbr))
                .map(str::to_owned);
            (seconds.div_euclid(60), abbr, long)
        }
    };
    Ok(date::format(
        ms,
        offset,
        zone,
        abbr.as_deref(),
        long.as_deref(),
        f,
        locale,
    ))
}

/// Whether `locale` writes a named zone's short name as its abbreviation
/// (`EST`), as browsers do with CLDR's names: North American zones in
/// English as written in the US and Canada. Any other zone is written by
/// its offset (`GMT+5:30`).
fn writes_abbreviation(locale: &str, abbr: &str) -> bool {
    const NORTH_AMERICAN: &[&str] = &[
        "EST", "EDT", "CST", "CDT", "MST", "MDT", "PST", "PDT", "AKST", "AKDT", "HST", "HDT",
    ];
    let mut tags = locale.split(['-', '_']);
    let english = tags.next().is_some_and(|l| l.eq_ignore_ascii_case("en"));
    let region =
        tags.find(|t| t.len() == 2 || t.len() == 3 && t.bytes().all(|b| b.is_ascii_digit()));
    english
        && region.is_none_or(|r| r.eq_ignore_ascii_case("US") || r.eq_ignore_ascii_case("CA"))
        && NORTH_AMERICAN.contains(&abbr)
}

/// The long name English uses for a North American zone's abbreviation
/// (`EST`: `Eastern Standard Time`), as browsers write it. The bundled
/// language data carries no long zone names.
fn long_name(zone: &str, abbr: &str) -> Option<&'static str> {
    if !zone.starts_with("America/") && zone != "Pacific/Honolulu" {
        return None;
    }
    Some(match abbr {
        "EST" => "Eastern Standard Time",
        "EDT" => "Eastern Daylight Time",
        "CST" => "Central Standard Time",
        "CDT" => "Central Daylight Time",
        "MST" => "Mountain Standard Time",
        "MDT" => "Mountain Daylight Time",
        "PST" => "Pacific Standard Time",
        "PDT" => "Pacific Daylight Time",
        "AKST" => "Alaska Standard Time",
        "AKDT" => "Alaska Daylight Time",
        "HST" => "Hawaii Standard Time",
        "HDT" => "Hawaii Daylight Time",
        _ => return None,
    })
}

fn format_with(cx: Ctx, this: Raw, value: Raw) -> R<Vec<Part>> {
    let (locale, format, zone) = {
        let d = data::<DateTimeFormat>(cx, this, "DateTimeFormat")?;
        (d.locale.clone(), d.format, d.zone)
    };
    let ms = time_value(cx, value)?;
    format_date(cx, &locale, &format, zone, ms)
}

native!(
    fn date_time_format_constructor(cx, this, args) {
        let locale = resolve(cx, args.get(0))?;
        let (mut format, zone, styles) =
            date_format(cx, args.get(1), Required::Any, Defaults::Date)?;
        if let Some(styles) = styles {
            styled(&mut format, styles, &locale);
        }
        calendar(&mut format, &locale);
        instance(cx, this, Class::DateTimeFormat, DateTimeFormat { locale, format, zone, styles, bound: None })
    }
);

native!(
    fn date_time_format_format(cx, this, args) {
        if let Some(bound) = &data::<DateTimeFormat>(cx, this, "DateTimeFormat")?.bound {
            return Ok(bound.clone_ref());
        }
        let f = js::closure(cx, vec![V::dup(cx, this)], |cx, captures, args| {
            let parts = format_with(cx, captures[0].raw(), args.get(0))?;
            js::string(cx, &join(&parts))
        })?;
        data::<DateTimeFormat>(cx, this, "DateTimeFormat")?.bound = Some(f.clone_ref());
        Ok(f)
    }
);

native!(
    fn date_time_format_to_parts(cx, this, args) {
        let parts = format_with(cx, this, args.get(0))?;
        parts_array(cx, &parts)
    }
);

native!(
    fn date_time_format_resolved_options(cx, this, args) {
        use date::{Month, Num, Text, Zone};
        let (locale, f, zone, styles) = {
            let d = data::<DateTimeFormat>(cx, this, "DateTimeFormat")?;
            (d.locale.clone(), d.format, d.zone, d.styles)
        };
        let o = js::new_object(cx)?;
        let set = |key: &str, value: V| js::define(cx, o.raw(), key, value, true);
        let text = |s: &str| js::string(cx, s);
        set("locale", text(&locale.name)?)?;
        set("calendar", text(f.calendar.unwrap_or(locale.dates.calendar).name())?)?;
        set(
            "numberingSystem",
            text(locale.numbers.numbering.system.as_str())?,
        )?;
        let zone = match zone {
            Zone::Utc => "UTC".to_owned(),
            Zone::Offset(m) => format!("{}{:02}:{:02}", if m < 0 { '-' } else { '+' }, m.abs() / 60, m.abs() % 60),
            Zone::Named(index) => super::web(cx).zones.get(index).name.clone(),
            Zone::Local => match local_zone_name(cx)? {
                Some(name) => name,
                None => {
                    let m = local_offset(cx, time_value(cx, js::UNDEFINED)?)?;
                    format!("{}{:02}:{:02}", if m < 0 { '-' } else { '+' }, m.abs() / 60, m.abs() % 60)
                }
            },
        };
        set("timeZone", text(&zone)?)?;
        if f.hour.is_some() {
            let cycle = f.cycle(&locale.dates);
            set("hourCycle", text(cycle.name())?)?;
            set("hour12", V::bool(matches!(cycle, date::HourCycle::H11 | date::HourCycle::H12)))?;
        }
        if let Some((date_style, time_style)) = styles {
            if !date_style.is_empty() {
                set("dateStyle", text(date_style)?)?;
            }
            if !time_style.is_empty() {
                set("timeStyle", text(time_style)?)?;
            }
            return Ok(o);
        }
        let text_name = |t: Text| match t {
            Text::Long => "long",
            Text::Short => "short",
            Text::Narrow => "narrow",
        };
        let num_name = |n: Num| match n {
            Num::Numeric => "numeric",
            Num::TwoDigit => "2-digit",
        };
        if let Some(w) = f.weekday {
            set("weekday", text(text_name(w))?)?;
        }
        if let Some(n) = f.year {
            set("year", text(num_name(n))?)?;
        }
        if let Some(m) = f.month {
            set("month", text(match m {
                Month::Num(n) => num_name(n),
                Month::Text(t) => text_name(t),
            })?)?;
        }
        for (key, value) in [("day", f.day), ("hour", f.hour), ("minute", f.minute), ("second", f.second)] {
            if let Some(n) = value {
                // Minutes and seconds are written with two digits next to
                // the hour, as browsers report.
                let n = if (key == "minute" && f.hour.is_some()) || (key == "second" && f.minute.is_some()) {
                    Num::TwoDigit
                } else {
                    n
                };
                set(key, text(num_name(n))?)?;
            }
        }
        if f.fraction > 0 {
            set("fractionalSecondDigits", V::num(f64::from(f.fraction)))?;
        }
        if let Some(name) = f.zone_name {
            set("timeZoneName", text(name.name())?)?;
        }
        Ok(o)
    }
);

// --- Collator ---------------------------------------------------------------

/// The collation options and the language they sort in.
fn collator(cx: Ctx, locales: Raw, options: Raw) -> R<(Locale, collate::Options, &'static str)> {
    use collate::{CaseFirst, Options, Sensitivity};
    // The first tag as written: `requested` keeps only the keywords the
    // formats read.
    let first = if js::is_undefined(locales) {
        None
    } else if js::is_object(locales) {
        let item = js::get(cx, locales, "0")?;
        (!item.is_undefined())
            .then(|| js::to_string(cx, item.raw()))
            .transpose()?
    } else {
        Some(js::to_string(cx, locales)?)
    };
    let o = self::options(cx, options)?;
    let usage = string_option(cx, &o, "usage", &["sort", "search"])?.unwrap_or("sort");
    let numeric = bool_option(cx, &o, "numeric")?;
    let case_first = string_option(cx, &o, "caseFirst", &["upper", "lower", "false"])?;
    let sensitivity = string_option(
        cx,
        &o,
        "sensitivity",
        &["base", "accent", "case", "variant"],
    )?;
    let ignore_punctuation = bool_option(cx, &o, "ignorePunctuation")?.unwrap_or(false);
    let locale = resolve(cx, locales)?;
    // The tag's own keywords (`de-u-kn`, `-u-kf-upper`), under the options.
    let keyword = |name| {
        first
            .as_deref()
            .and_then(|t| locale::unicode_keyword(t, name))
    };
    // `kn` alone means `true` (`unicode_keyword` reads keywords with values).
    let kn_alone = first.as_deref().is_some_and(|t| {
        let subtags: Vec<&str> = t.split('-').collect();
        let u = subtags.iter().position(|s| s.eq_ignore_ascii_case("u"));
        u.is_some_and(|u| {
            subtags[u + 1..].iter().enumerate().any(|(i, s)| {
                s.eq_ignore_ascii_case("kn") && subtags.get(u + 2 + i).is_none_or(|n| n.len() <= 2)
            })
        })
    });
    let numeric = numeric.unwrap_or_else(|| kn_alone || matches!(keyword("kn"), Some("true")));
    let case_first = case_first.or(match keyword("kf") {
        Some("upper") => Some("upper"),
        Some("lower") => Some("lower"),
        _ => None,
    });
    let options = Options {
        sensitivity: match sensitivity {
            Some("base") => Sensitivity::Base,
            Some("accent") => Sensitivity::Accent,
            Some("case") => Sensitivity::Case,
            _ => Sensitivity::Variant,
        },
        numeric,
        case_first: match case_first {
            Some("upper") => CaseFirst::Upper,
            Some("lower") => CaseFirst::Lower,
            _ => CaseFirst::False,
        },
        ignore_punctuation,
    };
    Ok((locale, options, usage))
}

fn compare_in(locale: &Locale, options: &collate::Options, a: &str, b: &str) -> f64 {
    match collate::compare(a, b, locale.tag.language(), options) {
        std::cmp::Ordering::Less => -1.0,
        std::cmp::Ordering::Equal => 0.0,
        std::cmp::Ordering::Greater => 1.0,
    }
}

struct Collator {
    locale: Locale,
    options: collate::Options,
    usage: &'static str,
    /// `compare`, bound to the object (made on first read).
    bound: Option<V>,
}

trace!(Collator { bound });

impl Object for Collator {}

native!(
    fn collator_constructor(cx, this, args) {
        let (locale, options, usage) = collator(cx, args.get(0), args.get(1))?;
        instance(cx, this, Class::Collator, Collator { locale, options, usage, bound: None })
    }
);

native!(
    fn collator_compare(cx, this, args) {
        if let Some(bound) = &data::<Collator>(cx, this, "Collator")?.bound {
            return Ok(bound.clone_ref());
        }
        let f = js::closure(cx, vec![V::dup(cx, this)], |cx, captures, args| {
            let a = js::to_string(cx, args.get(0))?;
            let b = js::to_string(cx, args.get(1))?;
            let c = data::<Collator>(cx, captures[0].raw(), "Collator")?;
            Ok(V::num(compare_in(&c.locale, &c.options, &a, &b)))
        })?;
        data::<Collator>(cx, this, "Collator")?.bound = Some(f.clone_ref());
        Ok(f)
    }
);

native!(
    fn collator_resolved_options(cx, this, args) {
        use collate::{CaseFirst, Sensitivity};
        let (locale, f, usage) = {
            let c = data::<Collator>(cx, this, "Collator")?;
            (c.locale.clone(), c.options, c.usage)
        };
        let o = js::new_object(cx)?;
        let set = |key: &str, value: V| js::define(cx, o.raw(), key, value, true);
        let text = |s: &str| js::string(cx, s);
        set("locale", text(locale.tag.as_str())?)?;
        set("usage", text(usage)?)?;
        set("sensitivity", text(match f.sensitivity {
            Sensitivity::Base => "base",
            Sensitivity::Accent => "accent",
            Sensitivity::Case => "case",
            Sensitivity::Variant => "variant",
        })?)?;
        set("ignorePunctuation", V::bool(f.ignore_punctuation))?;
        set("collation", text("default")?)?;
        set("numeric", V::bool(f.numeric))?;
        set("caseFirst", text(match f.case_first {
            CaseFirst::Upper => "upper",
            CaseFirst::Lower => "lower",
            CaseFirst::False => "false",
        })?)?;
        Ok(o)
    }
);

native!(
    /// `String.prototype.localeCompare`: `Intl.Collator` without the object.
    fn string_locale_compare(cx, this, args) {
        if js::is_nullish(this) {
            return Err(js::type_error(cx, "String.prototype.localeCompare called on null or undefined"));
        }
        let a = js::to_string(cx, this)?;
        let b = js::to_string(cx, args.get(0))?;
        let (locale, options, _) = collator(cx, args.get(1), args.get(2))?;
        Ok(V::num(compare_in(&locale, &options, &a, &b)))
    }
);

// --- The prototypes' toLocaleString -----------------------------------------

native!(
    /// `Number.prototype.toLocaleString` and `BigInt.prototype.
    /// toLocaleString`: `Intl.NumberFormat` without the object.
    fn number_to_locale_string(cx, this, args) {
        // SAFETY: an inline tag read.
        let tag = unsafe { qjs::JS_VALUE_GET_TAG(this) };
        let value = if tag == qjs::JS_TAG_BIG_INT || tag == qjs::JS_TAG_SHORT_BIG_INT {
            number_value(cx, this)?
        } else {
            // A Number object or a number (`valueOf` unwraps the object).
            number::Value::from_f64(js::to_number(cx, this)?)
        };
        let locale = resolve(cx, args.get(0))?;
        let format = number_format(cx, args.get(1))?;
        let parts = number::format(&value, &format, &locale.numbers);
        js::string(cx, &join(&parts))
    }
);

fn date_to_locale(
    cx: Ctx,
    this: Raw,
    args: js::Args<'_>,
    required: Required,
    defaults: Defaults,
) -> R<V> {
    // SAFETY: an inline class check.
    if !unsafe { qjs::JS_IsDate(this) } {
        return Err(js::type_error(cx, "this is not a Date object."));
    }
    let ms = js::to_number(cx, this)?;
    if !ms.is_finite() {
        return js::string(cx, "Invalid Date");
    }
    let locale = resolve(cx, args.get(0))?;
    let (mut format, zone, styles) = date_format(cx, args.get(1), required, defaults)?;
    if let Some(styles) = styles {
        styled(&mut format, styles, &locale);
    }
    calendar(&mut format, &locale);
    let parts = format_date(cx, &locale, &format, zone, ms)?;
    js::string(cx, &join(&parts))
}

native!(
    fn date_to_locale_string(cx, this, args) {
        date_to_locale(cx, this, args, Required::Any, Defaults::All)
    }
);

native!(
    fn date_to_locale_date_string(cx, this, args) {
        date_to_locale(cx, this, args, Required::Date, Defaults::Date)
    }
);

native!(
    fn date_to_locale_time_string(cx, this, args) {
        date_to_locale(cx, this, args, Required::Time, Defaults::Time)
    }
);

/// Replaces the engine's `toLocaleString`s (which ignore locales and
/// options) with these.
pub(crate) fn install(cx: Ctx) -> R<()> {
    let g = js::global(cx);
    type Methods = &'static [(&'static std::ffi::CStr, js::Native, c_int)];
    let methods: [(&str, Methods); 4] = [
        ("String", &[(c"localeCompare", string_locale_compare, 1)]),
        ("Number", &[(c"toLocaleString", number_to_locale_string, 0)]),
        ("BigInt", &[(c"toLocaleString", number_to_locale_string, 0)]),
        (
            "Date",
            &[
                (c"toLocaleString", date_to_locale_string, 0),
                (c"toLocaleDateString", date_to_locale_date_string, 0),
                (c"toLocaleTimeString", date_to_locale_time_string, 0),
            ],
        ),
    ];
    for (class, methods) in methods {
        let ctor = js::get(cx, g.raw(), class)?;
        let proto = js::get(cx, ctor.raw(), "prototype")?;
        for (name, f, length) in methods {
            let func = js::function(cx, name, *f, *length)?;
            // SAFETY: the property takes the function; non-enumerable, as
            // built-in methods are.
            let r = unsafe {
                qjs::JS_DefinePropertyValueStr(
                    cx,
                    proto.raw(),
                    name.as_ptr(),
                    func.take(),
                    (qjs::JS_PROP_WRITABLE | qjs::JS_PROP_CONFIGURABLE) as c_int,
                )
            };
            if r < 0 {
                return Err(js::Throw);
            }
        }
    }
    Ok(())
}

/// The `Intl` object: the namespace of the classes.
pub(crate) fn namespace(cx: Ctx) -> R<V> {
    let global = js::new_object(cx)?;
    for (name, class) in [
        ("NumberFormat", Class::NumberFormat),
        ("DateTimeFormat", Class::DateTimeFormat),
        ("ListFormat", Class::ListFormat),
        ("RelativeTimeFormat", Class::RelativeTimeFormat),
        ("PluralRules", Class::PluralRules),
        ("Collator", Class::Collator),
    ] {
        let ctor = super::constructor(cx, class)?;
        js::define(cx, global.raw(), name, ctor, false)?;
    }
    let f = js::function(cx, c"getCanonicalLocales", get_canonical_locales, 1)?;
    js::define(cx, global.raw(), "getCanonicalLocales", f, false)?;
    let f = js::function(cx, c"supportedValuesOf", supported_values_of, 1)?;
    js::define(cx, global.raw(), "supportedValuesOf", f, false)?;
    let tag = js::string(cx, "Intl")?;
    // SAFETY: the property takes the string.
    unsafe {
        qjs::JS_DefinePropertyValue(
            cx,
            global.raw(),
            qjs::JS_ATOM_Symbol_toStringTag as _,
            tag.take(),
            qjs::JS_PROP_CONFIGURABLE as c_int,
        );
    }
    Ok(global)
}

pub(crate) const SPECS: &[Spec] = &[
    Spec {
        class: Class::NumberFormat,
        name: c"NumberFormat",
        parent: None,
        constructor: Some((number_format_constructor, 0)),
        methods: &[
            (Key::Name(c"formatToParts"), number_format_to_parts, 1),
            (
                Key::Name(c"resolvedOptions"),
                number_format_resolved_options,
                0,
            ),
        ],
        accessors: &[(c"format", number_format_format, None)],
        statics: &[(c"supportedLocalesOf", supported_locales_of, 1)],
        constants: &[],
        global: false,
        ts: super::ClassTs::NONE,
    },
    Spec {
        class: Class::DateTimeFormat,
        name: c"DateTimeFormat",
        parent: None,
        constructor: Some((date_time_format_constructor, 0)),
        methods: &[
            (Key::Name(c"formatToParts"), date_time_format_to_parts, 1),
            (
                Key::Name(c"resolvedOptions"),
                date_time_format_resolved_options,
                0,
            ),
        ],
        accessors: &[(c"format", date_time_format_format, None)],
        statics: &[(c"supportedLocalesOf", supported_locales_of, 1)],
        constants: &[],
        global: false,
        ts: super::ClassTs::NONE,
    },
    Spec {
        class: Class::ListFormat,
        name: c"ListFormat",
        parent: None,
        constructor: Some((list_format_constructor, 0)),
        methods: &[
            (Key::Name(c"formatToParts"), list_format_to_parts, 1),
            (
                Key::Name(c"resolvedOptions"),
                list_format_resolved_options,
                0,
            ),
        ],
        accessors: &[(c"format", list_format_format, None)],
        statics: &[(c"supportedLocalesOf", supported_locales_of, 1)],
        constants: &[],
        global: false,
        ts: super::ClassTs::NONE,
    },
    Spec {
        class: Class::RelativeTimeFormat,
        name: c"RelativeTimeFormat",
        parent: None,
        constructor: Some((relative_time_format_constructor, 0)),
        methods: &[
            (
                Key::Name(c"formatToParts"),
                relative_time_format_to_parts,
                2,
            ),
            (
                Key::Name(c"resolvedOptions"),
                relative_time_format_resolved_options,
                0,
            ),
        ],
        accessors: &[(c"format", relative_time_format_format, None)],
        statics: &[(c"supportedLocalesOf", supported_locales_of, 1)],
        constants: &[],
        global: false,
        ts: super::ClassTs::NONE,
    },
    Spec {
        class: Class::PluralRules,
        name: c"PluralRules",
        parent: None,
        constructor: Some((plural_rules_constructor, 0)),
        methods: &[
            (Key::Name(c"select"), plural_rules_select, 1),
            (
                Key::Name(c"resolvedOptions"),
                plural_rules_resolved_options,
                0,
            ),
        ],
        accessors: &[],
        statics: &[(c"supportedLocalesOf", supported_locales_of, 1)],
        constants: &[],
        global: false,
        ts: super::ClassTs::NONE,
    },
    Spec {
        class: Class::Collator,
        name: c"Collator",
        parent: None,
        constructor: Some((collator_constructor, 0)),
        methods: &[(Key::Name(c"resolvedOptions"), collator_resolved_options, 0)],
        accessors: &[(c"compare", collator_compare, None)],
        statics: &[(c"supportedLocalesOf", supported_locales_of, 1)],
        constants: &[],
        global: false,
        ts: super::ClassTs::NONE,
    },
];

use number::{Rounding, RoundingMode};

#[derive(Clone, Copy)]
struct PluralRules {
    tag: nsh_core::platform::Locale,
    ordinal: bool,
    min_integer: u8,
    rounding: Rounding,
    rounding_mode: RoundingMode,
    strip_if_integer: bool,
}

trace!(PluralRules {});

impl Object for PluralRules {}

fn plural_categories(lang: &str, ordinal: bool) -> &'static [&'static str] {
    if ordinal {
        return match lang {
            "en" => &["one", "two", "few", "other"],
            "fr" | "sv" => &["one", "other"],
            "it" => &["many", "other"],
            _ => &["other"],
        };
    }
    match lang {
        "zh" | "ja" | "ko" | "th" | "vi" | "id" | "ms" => &["other"],
        "es" | "fr" | "it" | "pt" => &["one", "many", "other"],
        "ru" | "uk" | "pl" => &["one", "few", "many", "other"],
        _ => &["one", "other"],
    }
}

/// CLDR 45+ plural category selection for cardinal and ordinal rules using
/// exact ECMA-402 formatted decimal operands.
fn plural_select(
    tag: &str,
    ordinal: bool,
    rounding: Rounding,
    rounding_mode: RoundingMode,
    strip_if_integer: bool,
    value: f64,
) -> &'static str {
    let Some(op) =
        number::PluralOperands::from_f64(value, rounding, rounding_mode, strip_if_integer)
    else {
        return "other";
    };
    let mut subtags = tag.split('-');
    let lang = subtags.next().unwrap_or("en");
    let is_pt_pt = lang == "pt"
        && subtags
            .take_while(|s| s.len() > 1)
            .any(|s| s.eq_ignore_ascii_case("PT"));

    if ordinal {
        if op.f_nonzero {
            return "other";
        }
        return match lang {
            "en" => {
                if op.mod10 == 1 && op.mod100 != 11 {
                    "one"
                } else if op.mod10 == 2 && op.mod100 != 12 {
                    "two"
                } else if op.mod10 == 3 && op.mod100 != 13 {
                    "few"
                } else {
                    "other"
                }
            }
            "fr" => {
                if op.i_is_one {
                    "one"
                } else {
                    "other"
                }
            }
            "sv" => {
                if matches!(op.mod10, 1 | 2) && !matches!(op.mod100, 11 | 12) {
                    "one"
                } else {
                    "other"
                }
            }
            "it" => {
                if matches!(op.i_exact, Some(8 | 11 | 80 | 800)) {
                    "many"
                } else {
                    "other"
                }
            }
            _ => "other",
        };
    }

    if is_pt_pt {
        return if op.i_is_one && op.v == 0 {
            "one"
        } else if op.div_million && op.v == 0 {
            "many"
        } else {
            "other"
        };
    }

    match lang {
        "zh" | "ja" | "ko" | "th" | "vi" | "id" | "ms" => "other",
        "fr" | "pt" => {
            if op.i_is_zero || op.i_is_one {
                "one"
            } else if op.div_million && op.v == 0 {
                "many"
            } else {
                "other"
            }
        }
        "hi" => {
            if op.i_is_zero || (op.i_is_one && !op.f_nonzero) {
                "one"
            } else {
                "other"
            }
        }
        "es" => {
            if op.i_is_one && !op.f_nonzero {
                "one"
            } else if op.div_million && op.v == 0 {
                "many"
            } else {
                "other"
            }
        }
        "it" => {
            if op.i_is_one && op.v == 0 {
                "one"
            } else if op.div_million && op.v == 0 {
                "many"
            } else {
                "other"
            }
        }
        "ru" | "uk" => {
            if op.v != 0 {
                "other"
            } else if op.mod10 == 1 && op.mod100 != 11 {
                "one"
            } else if matches!(op.mod10, 2..=4) && !matches!(op.mod100, 12..=14) {
                "few"
            } else {
                "many"
            }
        }
        "pl" => {
            if op.v != 0 {
                "other"
            } else if op.i_is_one {
                "one"
            } else if matches!(op.mod10, 2..=4) && !matches!(op.mod100, 12..=14) {
                "few"
            } else {
                "many"
            }
        }
        _ => {
            if op.i_is_one && op.v == 0 {
                "one"
            } else {
                "other"
            }
        }
    }
}

native!(
    fn plural_rules_constructor(cx, this, args) {
        let locale = resolve(cx, args.get(0))?;
        let opts = options(cx, args.get(1))?;
        let kind = string_option(cx, &opts, "type", &["cardinal", "ordinal"])?;
        let min_integer = number_option(cx, &opts, "minimumIntegerDigits", 1, 21)?.unwrap_or(1);
        let mnfd = number_option(cx, &opts, "minimumFractionDigits", 0, 100)?;
        let mxfd = number_option(cx, &opts, "maximumFractionDigits", 0, 100)?;
        let mnsd = number_option(cx, &opts, "minimumSignificantDigits", 1, 21)?;
        let mxsd = number_option(cx, &opts, "maximumSignificantDigits", 1, 21)?;
        let priority = string_option(
            cx,
            &opts,
            "roundingPriority",
            &["auto", "morePrecision", "lessPrecision"],
        )?
        .unwrap_or("auto");
        let rounding_mode = string_option(
            cx,
            &opts,
            "roundingMode",
            &[
                "ceil",
                "floor",
                "expand",
                "trunc",
                "halfCeil",
                "halfFloor",
                "halfExpand",
                "halfTrunc",
                "halfEven",
            ],
        )?
        .and_then(RoundingMode::from_str)
        .unwrap_or_default();
        let strip_if_integer = string_option(
            cx,
            &opts,
            "trailingZeroDisplay",
            &["auto", "stripIfInteger"],
        )? == Some("stripIfInteger");
        let has_sd = mnsd.is_some() || mxsd.is_some();
        let has_fd = mnfd.is_some() || mxfd.is_some();
        let need_sd = priority != "auto" || has_sd;
        let need_fd = priority != "auto" || !has_sd;
        let (min_sig, max_sig) = (mnsd.unwrap_or(1), mxsd.unwrap_or(21));
        if need_sd && min_sig > max_sig {
            return Err(js::range_error(
                cx,
                "maximumSignificantDigits value is out of range.",
            ));
        }
        let (min_frac, max_frac) = match (mnfd, mxfd) {
            _ if !has_fd => (0, 3),
            (Some(min), Some(max)) if min > max => {
                return Err(js::range_error(
                    cx,
                    "maximumFractionDigits value is out of range.",
                ));
            }
            (Some(min), Some(max)) => (min, max),
            (Some(min), None) => (min, 3u8.max(min)),
            (None, Some(max)) => (0, max),
            (None, None) => (0, 3),
        };
        let rounding = match (need_sd, need_fd) {
            (true, false) => Rounding::Significant {
                min: min_sig,
                max: max_sig,
            },
            (false, true) => Rounding::Fraction {
                min: min_frac,
                max: max_frac,
            },
            _ => Rounding::Both {
                min_fraction: min_frac,
                max_fraction: max_frac,
                min_significant: min_sig,
                max_significant: max_sig,
                more: priority != "lessPrecision",
            },
        };
        instance(
            cx,
            this,
            Class::PluralRules,
            PluralRules {
                tag: locale.tag,
                ordinal: kind == Some("ordinal"),
                min_integer,
                rounding,
                rounding_mode,
                strip_if_integer,
            },
        )
    }
);

native!(
    fn plural_rules_select(cx, this, args) {
        let rules = *data::<PluralRules>(cx, this, "PluralRules")?;
        let value = js::to_number(cx, args.get(0))?;
        js::string(
            cx,
            plural_select(
                rules.tag.as_str(),
                rules.ordinal,
                rules.rounding,
                rules.rounding_mode,
                rules.strip_if_integer,
                value,
            ),
        )
    }
);

native!(
    fn plural_rules_resolved_options(cx, this, _args) {
        let rules = *data::<PluralRules>(cx, this, "PluralRules")?;
        let o = js::new_object(cx)?;
        js::define(
            cx,
            o.raw(),
            "locale",
            js::string(cx, rules.tag.as_str())?,
            true,
        )?;
        js::define(
            cx,
            o.raw(),
            "type",
            js::string(cx, if rules.ordinal { "ordinal" } else { "cardinal" })?,
            true,
        )?;
        js::define(
            cx,
            o.raw(),
            "minimumIntegerDigits",
            V::num(f64::from(rules.min_integer)),
            true,
        )?;
        let (fraction, significant) = match rules.rounding {
            Rounding::Fraction { min, max } => (Some((min, max)), None),
            Rounding::Significant { min, max } => (None, Some((min, max))),
            Rounding::Both {
                min_fraction,
                max_fraction,
                min_significant,
                max_significant,
                ..
            } => (
                Some((min_fraction, max_fraction)),
                Some((min_significant, max_significant)),
            ),
        };
        if let Some((min, max)) = fraction {
            js::define(
                cx,
                o.raw(),
                "minimumFractionDigits",
                V::num(f64::from(min)),
                true,
            )?;
            js::define(
                cx,
                o.raw(),
                "maximumFractionDigits",
                V::num(f64::from(max)),
                true,
            )?;
        }
        if let Some((min, max)) = significant {
            js::define(
                cx,
                o.raw(),
                "minimumSignificantDigits",
                V::num(f64::from(min)),
                true,
            )?;
            js::define(
                cx,
                o.raw(),
                "maximumSignificantDigits",
                V::num(f64::from(max)),
                true,
            )?;
        }
        let lang = rules.tag.as_str().split('-').next().unwrap_or("en");
        let cats = plural_categories(lang, rules.ordinal);
        let mut items = Vec::with_capacity(cats.len());
        for cat in cats {
            items.push(js::string(cx, cat)?);
        }
        let arr = js::new_array(cx, items)?;
        js::define(cx, o.raw(), "pluralCategories", arr, true)?;
        js::define(
            cx,
            o.raw(),
            "roundingMode",
            js::string(cx, rules.rounding_mode.as_str())?,
            true,
        )?;
        js::define(
            cx,
            o.raw(),
            "trailingZeroDisplay",
            js::string(
                cx,
                if rules.strip_if_integer {
                    "stripIfInteger"
                } else {
                    "auto"
                },
            )?,
            true,
        )?;
        Ok(o)
    }
);

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn the_systems_zone_is_the_one_tz_names() {
        use SystemZone::{Named, Unknown, Unnamed};
        let named = |name: &str| Named(name.to_owned());
        // A system zone other than UTC, so that falling back on it shows.
        let singapore = || TimeZone::parse("Asia/Singapore");
        let zone = |tz: Option<&str>| system_zone_of(tz, singapore);
        // `TZ=GMT` is the zone `Date`'s local times follow, eight hours
        // from the system's, and the system is not asked.
        assert_eq!(zone(Some("GMT")), named("GMT"));
        assert_eq!(
            system_zone_of(Some("GMT"), || unreachable!("TZ names the zone")),
            named("GMT")
        );
        for name in ["UTC", "EST", "Japan", "Etc/GMT+5", "Europe/Berlin"] {
            assert_eq!(zone(Some(name)), named(name));
            assert_eq!(zone(Some(&format!(":{name}"))), named(name));
        }
        assert_eq!(zone(Some("")), named("UTC"));
        assert_eq!(
            zone(Some("/usr/share/zoneinfo/Asia/Tokyo")),
            named("Asia/Tokyo")
        );
        // Unset, or the system's own file: the system's zone.
        assert_eq!(zone(None), named("Asia/Singapore"));
        assert_eq!(zone(Some(":/etc/localtime")), named("Asia/Singapore"));
        // A POSIX rule is local time named by its text, not the system's
        // zone (nine hours from Singapore's), nor one offset: a `timeZone`
        // naming it keeps its daylight saving time.
        for rule in ["JST-9", "<+08>-8", "CET-1CEST,M3.5.0,M10.5.0/3"] {
            assert_eq!(zone(Some(rule)), named(rule));
            assert_eq!(zone(Some(&format!(":{rule}"))), named(rule));
        }
        // What the C library cannot read (it takes UTC) is named as set,
        // and a lone `:` is local time without a name.
        assert_eq!(zone(Some("Not a zone")), named("Not a zone"));
        assert_eq!(zone(Some(":")), Unnamed);
        // Where nothing tells (Windows, Android), nothing known: the
        // platform's report is asked instead.
        assert_eq!(system_zone_of(None, || None), Unknown);
        assert_eq!(system_zone_of(Some("GMT"), || None), named("GMT"));
    }

    #[test]
    fn a_zone_of_one_offset_is_local_time_only_with_its_offset() {
        // Singapore (+08:00), London in winter and summer.
        for (name, offsets, local) in [
            ("UTC", [480, 480], false),
            ("UTC", [0, 60], false),
            ("UTC", [0, 0], true),
            ("Etc/UTC", [0, 0], true),
            ("+08:00", [480, 480], true),
            ("+08:00", [450, 480], false),
            // A zone's name: its offsets are the database's.
            ("Asia/Singapore", [480, 480], true),
            ("Europe/London", [0, 60], true),
            ("GMT+01:00", [60, 60], true),
        ] {
            assert_eq!(may_be_local(name, offsets), local, "{name} at {offsets:?}");
        }
    }

    #[test]
    fn parse_offset_handles_unicode_minus_and_rejects_malformed_offsets() {
        for (input, expected) in [
            ("+08:00", Some(480)),
            ("-05:00", Some(-300)),
            ("\u{2212}05:00", Some(-300)),
            ("+0800", Some(480)),
            ("-0530", Some(-330)),
            ("\u{2212}0530", Some(-330)),
            ("+08", Some(480)),
            ("-05", Some(-300)),
            ("\u{2212}05", Some(-300)),
            ("+00:00", Some(0)),
            ("-00:00", Some(0)),
            ("\u{2212}00:00", Some(0)),
            ("+23:59", Some(1439)),
            ("\u{2212}23:59", Some(-1439)),
        ] {
            assert_eq!(parse_offset(input), expected, "{input:?}");
        }
        for invalid in [
            "",
            "+",
            "-",
            "\u{2212}",
            "05:00",
            "€05:00",
            "€05",
            "—05:00",
            "–05:00",
            "+0:800",
            "+08::00",
            "+080:0",
            "+:0800",
            "+0800:",
            "+0:8",
            "+08:",
            "+:08",
            "\u{2212}0:500",
            "+08:0",
            "+8:00",
            "+08:00:00",
            "+24:00",
            "-24:00",
            "+08:60",
            "+０８:００",
            "+é",
        ] {
            assert_eq!(parse_offset(invalid), None, "{invalid:?}");
        }
    }
}
