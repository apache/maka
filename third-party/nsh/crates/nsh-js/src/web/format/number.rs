//! Number formatting (`Intl.NumberFormat`, `Number.prototype.
//! toLocaleString`): decimal digits rounded half away from zero (from the
//! shortest representation of a double, as ICU does: `1.005` rounds to
//! `1.01`), grouped and signed by the locale, with percent, currency, unit,
//! compact and scientific forms. The output is a list of parts
//! (`formatToParts`); `format` joins them. The digits are the
//! numbering system's: the language's own, or the one the tag asks for
//! (`fa-u-nu-latn`). A language whose are not Latin has them written once,
//! where the parts leave [`format`] (`Numbers::write_digits`), so every
//! caller gets them.

use super::{
    Part,
    locale::{Numbers, Units, english_units},
    plural::{self, Category, Operands},
};

/// What is formatted besides the number.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Style {
    Decimal,
    Percent,
    Currency {
        code: String,
        display: CurrencyDisplay,
    },
    Unit {
        unit: String,
        display: UnitDisplay,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CurrencyDisplay {
    Symbol,
    NarrowSymbol,
    Code,
    Name,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnitDisplay {
    Short,
    Narrow,
    Long,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Notation {
    Standard,
    Scientific,
    Engineering,
    Compact { long: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SignDisplay {
    Auto,
    Never,
    Always,
    ExceptZero,
    Negative,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Grouping {
    Always,
    /// The locale's (`true`).
    Auto,
    Min2,
    Off,
}

/// How digits are rounded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rounding {
    Fraction {
        min: u8,
        max: u8,
    },
    Significant {
        min: u8,
        max: u8,
    },
    /// Both, keeping the more precise (`morePrecision`, compact's default)
    /// or the less precise result.
    Both {
        min_fraction: u8,
        max_fraction: u8,
        min_significant: u8,
        max_significant: u8,
        more: bool,
    },
}

/// Resolved options.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Format {
    pub(crate) style: Style,
    pub(crate) notation: Notation,
    pub(crate) sign: SignDisplay,
    pub(crate) grouping: Grouping,
    pub(crate) min_integer: u8,
    pub(crate) rounding: Rounding,
    /// `trailingZeroDisplay: "stripIfInteger"`.
    pub(crate) strip_if_integer: bool,
}

#[cfg(test)]
impl Format {
    /// `toLocaleString()`'s: up to three fraction digits, grouped.
    pub(crate) const DEFAULT: Format = Format {
        style: Style::Decimal,
        notation: Notation::Standard,
        sign: SignDisplay::Auto,
        grouping: Grouping::Auto,
        min_integer: 1,
        rounding: Rounding::Fraction { min: 0, max: 3 },
        strip_if_integer: false,
    };
}

/// ECMA-402 rounding modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum RoundingMode {
    Ceil,
    Floor,
    Expand,
    Trunc,
    HalfCeil,
    HalfFloor,
    #[default]
    HalfExpand,
    HalfTrunc,
    HalfEven,
}

impl RoundingMode {
    pub(crate) fn from_str(s: &str) -> Option<Self> {
        match s {
            "ceil" => Some(Self::Ceil),
            "floor" => Some(Self::Floor),
            "expand" => Some(Self::Expand),
            "trunc" => Some(Self::Trunc),
            "halfCeil" => Some(Self::HalfCeil),
            "halfFloor" => Some(Self::HalfFloor),
            "halfExpand" => Some(Self::HalfExpand),
            "halfTrunc" => Some(Self::HalfTrunc),
            "halfEven" => Some(Self::HalfEven),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Ceil => "ceil",
            Self::Floor => "floor",
            Self::Expand => "expand",
            Self::Trunc => "trunc",
            Self::HalfCeil => "halfCeil",
            Self::HalfFloor => "halfFloor",
            Self::HalfExpand => "halfExpand",
            Self::HalfTrunc => "halfTrunc",
            Self::HalfEven => "halfEven",
        }
    }
}

/// Exact CLDR plural operands computed from the ECMA-402 rounded decimal digits.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PluralOperands {
    pub(crate) i_is_zero: bool,
    pub(crate) i_is_one: bool,
    pub(crate) i_exact: Option<u64>,
    pub(crate) mod10: u8,
    pub(crate) mod100: u8,
    pub(crate) div_million: bool,
    pub(crate) v: usize,
    pub(crate) f_nonzero: bool,
}

impl PluralOperands {
    /// Returns None for NaN / Infinity (which always map to "other").
    pub(crate) fn from_f64(
        value: f64,
        rounding: Rounding,
        mode: RoundingMode,
        strip_if_integer: bool,
    ) -> Option<Self> {
        let Value::Finite(decimal) = Value::from_f64(value) else {
            return None;
        };
        let (rounded, mut min_frac) = decimal.rounded_with_mode(rounding, mode);
        if strip_if_integer && rounded.is_integer() {
            min_frac = 0;
        }
        let (int, frac) = rounded.split(1, min_frac);
        let bytes = int.as_bytes();
        let i_is_zero = bytes.iter().all(|&b| b == b'0');
        let i_is_one = int == "1";
        let mod10 = bytes.last().map_or(0, |&b| b - b'0');
        let mod100 = int
            .get(int.len().saturating_sub(2)..)
            .and_then(|s| s.parse::<u8>().ok())
            .unwrap_or(0);
        let div_million =
            !i_is_zero && bytes.len() > 6 && bytes[bytes.len() - 6..].iter().all(|&b| b == b'0');
        let i_exact = int.parse::<u64>().ok();
        let v = frac.len();
        let f_nonzero = frac.bytes().any(|b| b != b'0');
        Some(Self {
            i_is_zero,
            i_is_one,
            i_exact,
            mod10,
            mod100,
            div_million,
            v,
            f_nonzero,
        })
    }
}

/// The fraction digits of a currency (ISO 4217): two unless listed, as
/// CLDR 49 has them, which is what browsers format with (`IQD` has none
/// where ISO 4217 gives three). Codes ISO 4217 has withdrawn are left out.
pub(crate) fn currency_digits(code: &str) -> u8 {
    match code {
        "JPY" | "KRW" | "VND" | "CLP" | "ISK" | "UGX" | "PYG" | "XAF" | "XOF" | "RWF" | "KMF"
        | "GNF" | "DJF" | "VUV" | "AFN" | "ALL" | "BIF" | "COP" | "HUF" | "IDR" | "IQD" | "IRR"
        | "KPW" | "LAK" | "LBP" | "MGA" | "MMK" | "SOS" | "SYP" | "UYI" | "XPF" | "YER" => 0,
        "BHD" | "KWD" | "OMR" | "JOD" | "LYD" | "TND" => 3,
        "CLF" | "UYW" => 4,
        _ => 2,
    }
}

/// A number to format.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Value {
    Nan,
    Infinite { negative: bool },
    Finite(Decimal),
}

/// A finite decimal: `0.d₁d₂… × 10^point`, without leading or trailing
/// zeros (zero has no digits).
#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct Decimal {
    pub(crate) negative: bool,
    pub(crate) digits: Vec<u8>,
    pub(crate) point: i32,
}

impl Value {
    /// A double, by its shortest representation.
    pub(crate) fn from_f64(x: f64) -> Value {
        if x.is_nan() {
            return Value::Nan;
        }
        if x.is_infinite() {
            return Value::Infinite { negative: x < 0.0 };
        }
        let negative = x.is_sign_negative();
        // `{:e}` writes the shortest digits that round-trip: `1.005e0`.
        let text = format!("{:e}", x.abs());
        let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
        let exponent: i32 = exponent.parse().unwrap_or(0);
        let digits: Vec<u8> = mantissa.bytes().filter(u8::is_ascii_digit).collect();
        let mut d = Decimal {
            negative,
            digits,
            point: exponent + 1,
        };
        d.normalize();
        Value::Finite(d)
    }

    /// A decimal string (`"-1234.5"`, `"1e21"`, a BigInt's digits); `None`
    /// when it is not one.
    pub(crate) fn parse(text: &str) -> Option<Value> {
        let text = text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        if text.is_empty() {
            return Some(Value::Finite(Decimal {
                negative: false,
                digits: Vec::new(),
                point: 0,
            }));
        }
        let (negative, rest) = match text.as_bytes().first() {
            Some(b'-') => (true, &text[1..]),
            Some(b'+') => (false, &text[1..]),
            _ => (false, text),
        };
        match rest {
            "Infinity" => return Some(Value::Infinite { negative }),
            "NaN" => return Some(Value::Nan),
            _ => {}
        }
        let (mantissa, exponent) = match rest.find(['e', 'E']) {
            Some(i) => (&rest[..i], parse_exponent(&rest[i + 1..])?),
            None => (rest, 0),
        };
        let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        if (int.is_empty() && frac.is_empty())
            || !int.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let mut digits: Vec<u8> = int.bytes().chain(frac.bytes()).collect();
        let lead = digits.iter().take_while(|&&d| d == b'0').count();
        digits.drain(..lead);
        let point = (int.len() as i64 - lead as i64).saturating_add(exponent);
        let max = MAX_POINT.max(text.len() as i64);
        if digits.is_empty() || point < -max {
            return Some(Value::Finite(Decimal {
                negative,
                ..Decimal::default()
            }));
        }
        if point > max {
            return Some(Value::Infinite { negative });
        }
        let mut d = Decimal {
            negative,
            digits,
            point: point as i32,
        };
        d.normalize();
        Some(Value::Finite(d))
    }
}

/// The most integer digits, or zeros after the point, a decimal string is
/// written out with; its own length where that is more (a BigInt's digits).
/// `1e999999999` is eleven bytes asking for a billion digits. Past it a
/// number is ∞ or 0, which ECMA-402 (`ToIntlMathematicalValue`) makes of any
/// string outside a double's range.
const MAX_POINT: i64 = 10_000;

/// A decimal exponent; one past `i64` as far as that goes.
fn parse_exponent(text: &str) -> Option<i64> {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let limit = if text.starts_with('-') {
        i64::MIN
    } else {
        i64::MAX
    };
    Some(text.parse().unwrap_or(limit))
}

impl Decimal {
    fn normalize(&mut self) {
        let lead = self.digits.iter().take_while(|&&d| d == b'0').count();
        self.digits.drain(..lead);
        self.point -= lead as i32;
        while self.digits.last() == Some(&b'0') {
            self.digits.pop();
        }
        if self.digits.is_empty() {
            self.point = 0;
        }
    }

    fn is_zero(&self) -> bool {
        self.digits.is_empty()
    }

    fn is_integer(&self) -> bool {
        self.digits.len() as i32 <= self.point
    }

    /// The power of ten of the first digit (`1234`: 3).
    fn magnitude(&self) -> i32 {
        self.point - 1
    }

    /// Keeps the first `keep` digits using the given ECMA-402 `RoundingMode`.
    fn round_with_mode(&mut self, keep: i32, mode: RoundingMode) {
        use std::cmp::Ordering;

        if self.digits.is_empty() {
            return;
        }
        if keep >= self.digits.len() as i32 {
            return;
        }
        let cmp_half = if keep < 0 {
            // Dropped tail is strictly non-zero and strictly less than half a ULP.
            Ordering::Less
        } else {
            let k = keep as usize;
            match self.digits[k].cmp(&b'5') {
                Ordering::Less => Ordering::Less,
                Ordering::Greater => Ordering::Greater,
                Ordering::Equal => {
                    if self.digits[k + 1..].iter().any(|&d| d != b'0') {
                        Ordering::Greater
                    } else {
                        Ordering::Equal
                    }
                }
            }
        };
        let kept_is_odd = if keep > 0 {
            (self.digits[keep as usize - 1] - b'0') % 2 == 1
        } else {
            false
        };
        let up = match mode {
            RoundingMode::Trunc => false,
            RoundingMode::Expand => true,
            RoundingMode::Ceil => !self.negative,
            RoundingMode::Floor => self.negative,
            RoundingMode::HalfExpand => cmp_half != Ordering::Less,
            RoundingMode::HalfTrunc => cmp_half == Ordering::Greater,
            RoundingMode::HalfCeil => {
                cmp_half == Ordering::Greater || (cmp_half == Ordering::Equal && !self.negative)
            }
            RoundingMode::HalfFloor => {
                cmp_half == Ordering::Greater || (cmp_half == Ordering::Equal && self.negative)
            }
            RoundingMode::HalfEven => {
                cmp_half == Ordering::Greater || (cmp_half == Ordering::Equal && kept_is_odd)
            }
        };
        if keep <= 0 {
            if up {
                self.digits.clear();
                self.digits.push(b'1');
                self.point = self.point - keep + 1;
            } else {
                self.digits.clear();
                self.point = 0;
            }
            self.normalize();
            return;
        }
        let k = keep as usize;
        self.digits.truncate(k);
        if up {
            let mut i = k;
            loop {
                if i == 0 {
                    self.digits.insert(0, b'1');
                    self.point += 1;
                    break;
                }
                i -= 1;
                if self.digits[i] == b'9' {
                    self.digits[i] = b'0';
                } else {
                    self.digits[i] += 1;
                    break;
                }
            }
        }
        self.normalize();
    }

    /// Rounded with `rounding`; the minimum fraction digits to show.
    fn rounded(&self, rounding: Rounding) -> (Decimal, usize) {
        self.rounded_with_mode(rounding, RoundingMode::HalfExpand)
    }

    /// Rounded with `rounding` and `mode`; the minimum fraction digits to show.
    fn rounded_with_mode(&self, rounding: Rounding, mode: RoundingMode) -> (Decimal, usize) {
        let fraction = |min: u8, max: u8| {
            let mut d = self.clone();
            d.round_with_mode(d.point + i32::from(max), mode);
            (d, usize::from(min), -i32::from(max))
        };
        let significant = |min: u8, max: u8| {
            let mut d = self.clone();
            d.round_with_mode(i32::from(max), mode);
            // ECMA-402 ToRawPrecision: zero uses exponent 0 (`point = 1`), and
            // non-zero values use the post-rounding exponent (carry-over across
            // a power of ten increments `d.point`).
            let point = if d.is_zero() { 1 } else { d.point };
            let magnitude = point - i32::from(max);
            let shown = i32::from(min) - point;
            (d, shown.max(0) as usize, magnitude)
        };
        let (d, min, _) = match rounding {
            Rounding::Fraction { min, max } => fraction(min, max),
            Rounding::Significant { min, max } => significant(min, max),
            Rounding::Both {
                min_fraction,
                max_fraction,
                min_significant,
                max_significant,
                more,
            } => {
                let f = fraction(min_fraction, max_fraction);
                let s = significant(min_significant, max_significant);
                // The smaller rounding magnitude is the more precise one.
                if (s.2 <= f.2) == more { s } else { f }
            }
        };
        (d, min)
    }

    /// The plural operands of the number as written with at least
    /// `min_fraction` fraction digits (none when `strip_if_integer` and
    /// they are all zero).
    fn operands(&self, min_fraction: usize, strip_if_integer: bool) -> Operands {
        let (int, frac) = self.split(1, min_fraction);
        let zero_fraction = frac.bytes().all(|b| b == b'0');
        Operands {
            i: int.parse().unwrap_or(u64::MAX),
            v: if strip_if_integer && zero_fraction {
                0
            } else {
                frac.len()
            },
            zero_fraction,
        }
    }

    /// The integer and fraction digits, with at least `min_fraction`
    /// fraction digits and `min_integer` integer ones.
    fn split(&self, min_integer: u8, min_fraction: usize) -> (String, String) {
        let mut int = String::new();
        let mut frac = String::new();
        for (i, &d) in self.digits.iter().enumerate() {
            if (i as i32) < self.point {
                int.push(char::from(d));
            } else {
                frac.push(char::from(d));
            }
        }
        for _ in self.digits.len() as i32..self.point {
            int.push('0');
        }
        if self.point < 0 {
            frac.insert_str(0, &"0".repeat((-self.point) as usize));
        }
        while frac.len() < min_fraction {
            frac.push('0');
        }
        while int.len() < usize::from(min_integer.max(1)) {
            int.insert(0, '0');
        }
        (int, frac)
    }
}

fn push(parts: &mut Vec<Part>, kind: &'static str, value: impl Into<String>) {
    let value = value.into();
    if !value.is_empty() {
        parts.push(Part { kind, value });
    }
}

/// Whether `c` is a bidi mark CLDR puts at a sign's ends (`\u{200e}−`,
/// `\u{61c}+`), keeping the sign on the number's side in right-to-left
/// text.
fn is_mark(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{61c}')
}

/// `text` as parts: the spaces and bidi marks at its ends literals, the
/// rest `kind`. Browsers write the mark before a sign the way they
/// write the one before a currency, as a literal of its own.
fn push_spaced(parts: &mut Vec<Part>, kind: &'static str, text: &str) {
    let core = text.trim_matches(|c: char| c.is_whitespace() || is_mark(c));
    let start = text.find(core).unwrap_or(0);
    push(parts, "literal", &text[..start]);
    push(parts, kind, core);
    push(parts, "literal", &text[start + core.len()..]);
}

/// Groups `int` into `parts`.
fn group(parts: &mut Vec<Part>, int: &str, numbers: &Numbers, grouping: Grouping) {
    let min = match grouping {
        Grouping::Off => {
            push(parts, "integer", int);
            return;
        }
        Grouping::Always => 1,
        Grouping::Min2 => 2,
        Grouping::Auto => numbers.min_grouping,
    };
    if int.len() < 3 + usize::from(min) {
        push(parts, "integer", int);
        return;
    }
    // Group sizes from the right: 3, then 3 (or 2 in India).
    let mut cuts = Vec::new();
    let mut end = int.len();
    let mut size = 3;
    while end > size {
        end -= size;
        cuts.push(end);
        if numbers.indian {
            size = 2;
        }
    }
    let mut start = 0;
    for &cut in cuts.iter().rev() {
        push(parts, "integer", &int[start..cut]);
        push(parts, "group", numbers.group.as_str());
        start = cut;
    }
    push(parts, "integer", &int[start..]);
}

/// A currency's symbol in a locale: its language's or region's from
/// CLDR ([`Numbers::currencies`]), the code where it has none.
fn currency_symbol(code: &str, display: CurrencyDisplay, numbers: &Numbers) -> String {
    match (display, numbers.currencies.get(code)) {
        (CurrencyDisplay::Symbol, Some((symbol, _))) => symbol.clone(),
        (CurrencyDisplay::NarrowSymbol, Some((_, narrow))) => narrow.clone(),
        _ => code.to_owned(),
    }
}

/// Whether CLDR's currency spacing puts a no-break space between `c`, the
/// symbol's character next to the number, and a digit where the pattern
/// has none (`currencySpacing`'s `[[:^S:]&[:^Z:]]`): after letters
/// (`Rp\u{a0}1.235`, `USD\u{a0}1.00`) and a dot (`Fr.\u{a0}1.00`), not
/// after a currency sign (`US$1.00`, `€1.00`).
fn spaced_from_digits(c: char) -> bool {
    let sign = matches!(
        c,
        '$' | '\u{a2}'..='\u{a5}'
            | '\u{58f}'
            | '\u{60b}'
            | '\u{9f2}'..='\u{9f3}'
            | '\u{e3f}'
            | '\u{17db}'
            | '\u{20a0}'..='\u{20c0}'
            | '\u{fdfc}'
            | '\u{ffe0}'..='\u{ffe1}'
            | '\u{ffe5}'..='\u{ffe6}'
    );
    !sign && !c.is_whitespace()
}

/// Whether `unit` is one this formatter knows (else a `RangeError`).
pub(crate) fn known_unit(unit: &str) -> bool {
    english_units().long.contains_key(unit)
}

/// `unit`'s pattern for `display` in the language of `numbers`, by the
/// plural category of the number as written; English's where the
/// language has none.
fn unit_pattern<'a>(
    numbers: &'a Numbers,
    unit: &str,
    display: UnitDisplay,
    operands: Option<Operands>,
) -> &'a str {
    let table = |units: &'a Units| match display {
        UnitDisplay::Long => &units.long,
        UnitDisplay::Short => &units.short,
        UnitDisplay::Narrow => &units.narrow,
    };
    let Some(forms) = table(&numbers.units)
        .get(unit)
        .or_else(|| table(english_units()).get(unit))
    else {
        return "{0}";
    };
    let category = operands.map_or(Category::Other, |n| {
        plural::category(&numbers.plural_tag, n)
    });
    forms.get(category)
}

/// A unit pattern's text before or after the number: its spaces as
/// literals, the rest as the unit (`"{0} km/h"`, `"攝氏 {0} 度"`).
fn push_unit(parts: &mut Vec<Part>, text: &str) {
    let core = text.trim_matches(char::is_whitespace);
    if core.is_empty() {
        push(parts, "literal", text);
        return;
    }
    let start = text.len() - text.trim_start_matches(char::is_whitespace).len();
    push(parts, "literal", &text[..start]);
    push(parts, "unit", core);
    push(parts, "literal", &text[start + core.len()..]);
}

/// The parts of `value`, their digits the language's.
pub(crate) fn format(value: &Value, f: &Format, numbers: &Numbers) -> Vec<Part> {
    format_with_operands(value, f, numbers).0
}

/// The parts of `value` and, for finite numbers, the plural operands of the
/// rounded digits as written.
pub(crate) fn format_with_operands(
    value: &Value,
    f: &Format,
    numbers: &Numbers,
) -> (Vec<Part>, Option<Operands>) {
    let mut parts = Vec::new();
    let (negative, number) = match value {
        Value::Nan => (false, None),
        Value::Infinite { negative } => (*negative, None),
        Value::Finite(d) => (d.negative, Some(d.clone())),
    };
    let mut body = Vec::new();
    let mut zero = false;
    let mut operands = None;
    match number {
        None if matches!(value, Value::Nan) => {
            // NaN counts as zero for `exceptZero`: it has no sign to show.
            zero = true;
            push(&mut body, "nan", numbers.nan.as_str());
        }
        None => push(&mut body, "infinity", "∞"),
        Some(mut d) => {
            if f.style == Style::Percent && !d.is_zero() {
                d.point += 2;
            }
            zero = number_body(&mut body, d, f, numbers, &mut operands);
        }
    }
    let sign = match (f.sign, negative, zero) {
        (SignDisplay::Never, ..) => None,
        (SignDisplay::Auto, true, _) => Some(true),
        (SignDisplay::Always, n, _) => Some(n),
        (SignDisplay::ExceptZero, n, false) => Some(n),
        (SignDisplay::Negative, true, false) => Some(true),
        _ => None,
    };
    let sign = |parts: &mut Vec<Part>| match sign {
        Some(true) => push_spaced(parts, "minusSign", &numbers.minus),
        Some(false) => push_spaced(parts, "plusSign", &numbers.plus),
        None => {}
    };
    match &f.style {
        Style::Decimal => {
            sign(&mut parts);
            parts.append(&mut body);
        }
        Style::Percent => {
            sign(&mut parts);
            if numbers.percent_before {
                push_spaced(&mut parts, "percentSign", &numbers.percent);
                parts.append(&mut body);
            } else {
                parts.append(&mut body);
                push_spaced(&mut parts, "percentSign", &numbers.percent);
            }
        }
        Style::Currency { code, display } => {
            for (kind, separator) in [
                ("group", &numbers.currency_group),
                ("decimal", &numbers.currency_decimal),
            ] {
                if let Some(separator) = separator {
                    for part in body.iter_mut().filter(|p| p.kind == kind) {
                        part.value.clone_from(separator);
                    }
                }
            }
            let symbol = currency_symbol(code, *display, numbers);
            let spaced = symbol.chars().last().is_some_and(spaced_from_digits);
            sign(&mut parts);
            if numbers.currency_before && *display != CurrencyDisplay::Name {
                push(&mut parts, "literal", numbers.currency_mark.as_str());
                push(&mut parts, "currency", symbol);
                let space = if numbers.currency_space.is_empty() && spaced {
                    "\u{a0}"
                } else {
                    numbers.currency_space.as_str()
                };
                push(&mut parts, "literal", space);
                parts.append(&mut body);
            } else {
                parts.append(&mut body);
                let space = if numbers.currency_space.is_empty() {
                    "\u{a0}"
                } else {
                    numbers.currency_space.as_str()
                };
                push(&mut parts, "literal", space);
                push(&mut parts, "currency", symbol);
            }
        }
        Style::Unit { unit, display } => {
            if unit == "percent" && *display != UnitDisplay::Long {
                // A short or narrow percent is written as a percent is, with
                // the language's percent sign and spacing (`5\u{a0}%`,
                // Turkish `-%5`), the sign as a `unit` part.
                sign(&mut parts);
                if numbers.percent_before {
                    push_unit(&mut parts, &numbers.percent);
                    parts.append(&mut body);
                } else {
                    parts.append(&mut body);
                    push_unit(&mut parts, &numbers.percent);
                }
            } else {
                // Other units keep the pattern's text first (`攝氏 -5 度`,
                // `yüzde -5`).
                let pattern = unit_pattern(numbers, unit, *display, operands);
                let (before, after) = pattern.split_once("{0}").unwrap_or(("", pattern));
                push_unit(&mut parts, before);
                sign(&mut parts);
                parts.append(&mut body);
                push_unit(&mut parts, after);
            }
        }
    }
    numbers.write_digits(&mut parts);
    (parts, operands)
}

/// The digits (and exponent or compact suffix) of a finite number into
/// `parts`; whether it rounded to zero. `operands`: the number as
/// written, for its plural category.
fn number_body(
    parts: &mut Vec<Part>,
    d: Decimal,
    f: &Format,
    numbers: &Numbers,
    operands: &mut Option<Operands>,
) -> bool {
    match f.notation {
        Notation::Standard => {
            let (d, min_fraction) = d.rounded(f.rounding);
            digits(parts, &d, min_fraction, f, numbers, f.grouping);
            *operands = Some(d.operands(min_fraction, f.strip_if_integer));
            d.is_zero()
        }
        Notation::Scientific | Notation::Engineering => {
            let step = if f.notation == Notation::Engineering {
                3
            } else {
                1
            };
            let exponent_of = |d: &Decimal| {
                if d.is_zero() {
                    0
                } else {
                    d.magnitude().div_euclid(step) * step
                }
            };
            let mut exponent = exponent_of(&d);
            let mut scaled = Decimal {
                point: d.point - exponent,
                ..d.clone()
            };
            let (mut rounded, mut min_fraction) = scaled.rounded(f.rounding);
            // Rounding up may reach the next power (9.9995 → 10).
            let after = exponent_of(&Decimal {
                point: rounded.point + exponent,
                ..rounded.clone()
            });
            if after != exponent {
                exponent = after;
                scaled.point = d.point - exponent;
                (rounded, min_fraction) = scaled.rounded(f.rounding);
            }
            digits(parts, &rounded, min_fraction, f, numbers, Grouping::Off);
            // Plural rules read the number the notation writes (`2,1E1
            // час`: 21).
            *operands = Some(
                Decimal {
                    point: rounded.point + exponent,
                    ..rounded.clone()
                }
                .operands(0, true),
            );
            push(parts, "exponentSeparator", numbers.exponential.as_str());
            if exponent < 0 {
                push_spaced(parts, "exponentMinusSign", &numbers.minus);
            }
            push(parts, "exponentInteger", exponent.abs().to_string());
            rounded.is_zero()
        }
        Notation::Compact { long } => {
            let units = if long {
                &numbers.compact_long
            } else {
                &numbers.compact_short
            };
            let unit_of = |magnitude: i32| {
                units
                    .iter()
                    .rev()
                    .find(|(power, _)| i32::from(*power) <= magnitude)
                    .map(|(power, suffix)| (*power, suffix.as_str()))
            };
            let mut unit = if d.is_zero() {
                None
            } else {
                unit_of(d.magnitude())
            };
            let scale = |unit: Option<(u8, &str)>| {
                let mut scaled = d.clone();
                if !scaled.is_zero() {
                    scaled.point -= unit.map_or(0, |(p, _)| i32::from(p));
                }
                scaled.rounded(f.rounding)
            };
            let (mut rounded, mut min_fraction) = scale(unit);
            // `999,999` rounds to `1000K`: written `1M`.
            if !rounded.is_zero() {
                let magnitude = rounded.magnitude() + unit.map_or(0, |(p, _)| i32::from(p));
                let next = unit_of(magnitude);
                if next != unit {
                    unit = next;
                    (rounded, min_fraction) = scale(unit);
                }
            }
            let grouping = if f.grouping == Grouping::Auto {
                Grouping::Min2
            } else {
                f.grouping
            };
            digits(parts, &rounded, min_fraction, f, numbers, grouping);
            // `2 тысячи часов`: plural rules read 2000.
            let power = unit.map_or(0, |(p, _)| i32::from(p));
            *operands = Some(if power == 0 {
                rounded.operands(min_fraction, f.strip_if_integer)
            } else {
                Decimal {
                    point: rounded.point + power,
                    ..rounded.clone()
                }
                .operands(0, true)
            });
            if let Some((_, suffix)) = unit {
                push_spaced(parts, "compact", suffix);
            }
            rounded.is_zero()
        }
    }
}

fn digits(
    parts: &mut Vec<Part>,
    d: &Decimal,
    min_fraction: usize,
    f: &Format,
    numbers: &Numbers,
    grouping: Grouping,
) {
    let (int, mut frac) = d.split(f.min_integer, min_fraction);
    if f.strip_if_integer && frac.bytes().all(|b| b == b'0') {
        frac.clear();
    }
    group(parts, &int, numbers, grouping);
    if !frac.is_empty() {
        push(parts, "decimal", numbers.decimal.as_str());
        push(parts, "fraction", frac);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::format::locale::resolve;

    fn fmt(tag: &str, x: f64, f: &Format) -> String {
        let locale = resolve(&[tag.to_owned()], "en-US");
        format(&Value::from_f64(x), f, &locale.numbers)
            .into_iter()
            .map(|p| p.value)
            .collect()
    }

    fn with(f: impl FnOnce(&mut Format)) -> Format {
        let mut format = Format::DEFAULT;
        f(&mut format);
        format
    }

    /// The `currency` style as the constructor resolves it without a digit
    /// option: rounded to the currency's default digits.
    fn money(code: &str, display: CurrencyDisplay) -> Format {
        with(|f| {
            f.style = Style::Currency {
                code: code.to_owned(),
                display,
            };
            let digits = currency_digits(code);
            f.rounding = Rounding::Fraction {
                min: digits,
                max: digits,
            };
        })
    }

    #[test]
    fn decimals_group_and_round_like_browsers() {
        let d = Format::DEFAULT;
        assert_eq!(fmt("en-US", 1234567.891, &d), "1,234,567.891");
        assert_eq!(fmt("en-US", 1234.5678, &d), "1,234.568");
        assert_eq!(fmt("en-US", 1.0005, &d), "1.001");
        assert_eq!(fmt("en-US", -0.0001, &d), "-0");
        assert_eq!(fmt("en-US", 0.0, &d), "0");
        assert_eq!(fmt("en-US", 999.9999, &d), "1,000");
        assert_eq!(fmt("en-US", 1e21, &d), "1,000,000,000,000,000,000,000");
        assert_eq!(fmt("de-DE", 1234567.891, &d), "1.234.567,891");
        assert_eq!(fmt("fr-FR", 1234.5, &d), "1\u{202f}234,5");
        assert_eq!(fmt("es-ES", 1234.5, &d), "1234,5");
        assert_eq!(fmt("es-ES", 12345.5, &d), "12.345,5");
        assert_eq!(fmt("en-IN", 12345678.0, &d), "1,23,45,678");
        assert_eq!(fmt("de-CH", 1234.5, &d), "1'234.5");
        assert_eq!(fmt("en-US", f64::NAN, &d), "NaN");
        assert_eq!(fmt("en-US", f64::NEG_INFINITY, &d), "-∞");
        let two = with(|f| f.rounding = Rounding::Fraction { min: 2, max: 2 });
        assert_eq!(fmt("en-US", 1.005, &two), "1.01");
        assert_eq!(fmt("en-US", 3.0, &two), "3.00");
        assert_eq!(fmt("en-US", 0.125, &two), "0.13");
        let off = with(|f| f.grouping = Grouping::Off);
        assert_eq!(fmt("en-US", 1234567.0, &off), "1234567");
        let sig = with(|f| f.rounding = Rounding::Significant { min: 1, max: 3 });
        assert_eq!(fmt("en-US", 123456.0, &sig), "123,000");
        assert_eq!(fmt("en-US", 0.0012345, &sig), "0.00123");
        let min_sig = with(|f| f.rounding = Rounding::Significant { min: 4, max: 21 });
        assert_eq!(fmt("en-US", 1.5, &min_sig), "1.500");
        assert_eq!(fmt("en-US", 0.0, &min_sig), "0.000");
        let int = with(|f| f.min_integer = 3);
        assert_eq!(fmt("en-US", 7.5, &int), "007.5");
    }

    /// Persian as ICU 78 formats it (`fa-IR`): its own (`arabext`) digits,
    /// its own separators, and a left-to-right mark keeping the sign and
    /// the currency on the number's side.
    #[test]
    fn persian_numbers_like_browsers() {
        let d = Format::DEFAULT;
        assert_eq!(fmt("fa-IR", 1234567.891, &d), "۱٬۲۳۴٬۵۶۷٫۸۹۱");
        assert_eq!(fmt("fa-IR", 123.5, &d), "۱۲۳٫۵");
        assert_eq!(fmt("fa-IR", -1234.5, &d), "\u{200e}\u{2212}۱٬۲۳۴٫۵");
        assert_eq!(fmt("fa-IR", -0.0, &d), "\u{200e}\u{2212}۰");
        assert_eq!(fmt("fa-IR", f64::NAN, &d), "ناعدد");
        assert_eq!(fmt("fa-IR", f64::INFINITY, &d), "∞");
        let plus = with(|f| f.sign = SignDisplay::Always);
        assert_eq!(fmt("fa-IR", 5.0, &plus), "\u{200e}+۵");
        let percent = with(|f| {
            f.style = Style::Percent;
            f.rounding = Rounding::Fraction { min: 0, max: 0 };
        });
        assert_eq!(fmt("fa-IR", -0.12, &percent), "\u{200e}\u{2212}۱۲\u{66a}");
        // The rial and the afghani have no fraction digits.
        assert_eq!(
            fmt("fa-IR", 1234.5, &money("USD", CurrencyDisplay::Symbol)),
            "\u{200e}$۱٬۲۳۴٫۵۰"
        );
        assert_eq!(
            fmt("fa-IR", 1234.5, &money("IRR", CurrencyDisplay::Symbol)),
            "\u{200e}ریال\u{a0}۱٬۲۳۵"
        );
        assert_eq!(
            fmt("fa-AF", 1234.5, &money("AFN", CurrencyDisplay::Symbol)),
            "؋\u{a0}۱٬۲۳۵"
        );
        let compact = with(|f| f.notation = Notation::Compact { long: false });
        assert_eq!(fmt("fa-IR", 1500000.0, &compact), "۱٫۵\u{a0}میلیون");
        assert_eq!(fmt("fa-IR", 2500.0, &compact), "۲٫۵\u{a0}هزار");
        let long = with(|f| f.notation = Notation::Compact { long: true });
        assert_eq!(fmt("fa-IR", 1500000.0, &long), "۱٫۵ میلیون");
        let sci = with(|f| f.notation = Notation::Scientific);
        assert_eq!(fmt("fa-IR", 12345.0, &sci), "۱٫۲۳۵×۱۰^۴");
        assert_eq!(fmt("fa-IR", 0.0012345, &sci), "۱٫۲۳۵×۱۰^\u{200e}\u{2212}۳");
        let int = with(|f| f.min_integer = 3);
        assert_eq!(fmt("fa-IR", 7.0, &int), "۰۰۷");
    }

    /// Every part carries the digits: the sign with its mark, the
    /// separators, the exponent.
    #[test]
    fn persian_parts_carry_their_digits() {
        let fa = resolve(&["fa-IR".to_owned()], "en-US");
        let parts = |x: f64, f: &Format| -> Vec<(String, String)> {
            format(&Value::from_f64(x), f, &fa.numbers)
                .into_iter()
                .map(|p| (p.kind.to_owned(), p.value))
                .collect()
        };
        let expected = |parts: &[(&str, &str)]| -> Vec<(String, String)> {
            parts
                .iter()
                .map(|(kind, value)| ((*kind).to_owned(), (*value).to_owned()))
                .collect()
        };
        // The mark before the sign is a literal of its own, as browsers
        // write it (Node 26: `literal` U+200E, then `minusSign` U+2212).
        assert_eq!(
            parts(-1234.5, &Format::DEFAULT),
            expected(&[
                ("literal", "\u{200e}"),
                ("minusSign", "\u{2212}"),
                ("integer", "۱"),
                ("group", "٬"),
                ("integer", "۲۳۴"),
                ("decimal", "٫"),
                ("fraction", "۵"),
            ])
        );
        let sci = with(|f| f.notation = Notation::Scientific);
        assert_eq!(
            parts(12345.0, &sci),
            expected(&[
                ("integer", "۱"),
                ("decimal", "٫"),
                ("fraction", "۲۳۵"),
                ("exponentSeparator", "×۱۰^"),
                ("exponentInteger", "۴"),
            ])
        );
    }

    /// A tag's numbering system (`-u-nu-latn`) writes its digits with the
    /// symbols browsers give it, as Node 26 (ICU 78.3) formats it.
    #[test]
    fn a_tags_numbering_system_writes_its_digits_and_symbols() {
        let d = Format::DEFAULT;
        // Persian's Latin system has Latin separators; any other system
        // takes them too.
        assert_eq!(fmt("fa-u-nu-latn", 1234567.89, &d), "1,234,567.89");
        assert_eq!(fmt("fa-u-nu-arabext", 1234567.89, &d), "۱٬۲۳۴٬۵۶۷٫۸۹");
        assert_eq!(fmt("fa-u-nu-beng", 1234567.89, &d), "১,২৩৪,৫৬৭.৮৯");
        assert_eq!(fmt("fa-u-nu-latn", 12345.6, &d), "12,345.6");
        assert_eq!(fmt("fa-u-nu-latn", 1234.5, &d), "1,234.5");
        // CLDR root's `arab` and `arabext` for a language without symbols of its own for them.
        assert_eq!(fmt("en-US-u-nu-arab", 1234567.89, &d), "١٬٢٣٤٬٥٦٧٫٨٩");
        assert_eq!(fmt("en-US-u-nu-arabext", 1234567.89, &d), "۱٬۲۳۴٬۵۶۷٫۸۹");
        assert_eq!(fmt("de-DE-u-nu-arab", 1234567.89, &d), "١٬٢٣٤٬٥٦٧٫٨٩");
        // Any other system keeps the language's symbols.
        assert_eq!(fmt("de-DE-u-nu-beng", 1234567.89, &d), "১.২৩৪.৫৬৭,৮৯");
        assert_eq!(fmt("hi-u-nu-deva", 1234.5, &d), "१,२३४.५");
        assert_eq!(fmt("th-u-nu-thai", 1234.5, &d), "๑,๒๓๔.๕");
        assert_eq!(fmt("zh-u-nu-hanidec", 1234.5, &d), "一,二三四.五");
        assert_eq!(fmt("ja-u-nu-fullwide", 1234.5, &d), "１,２３４.５");
        assert_eq!(fmt("fa-u-nu-LATN", 1234.5, &d), "1,234.5");
        // Swedish states its own separators for them.
        assert_eq!(fmt("sv-u-nu-arab", 1234.5, &d), "١\u{a0}٢٣٤٫٥");
        assert_eq!(fmt("sv-u-nu-arabext", 1234.5, &d), "۱\u{a0}۲۳۴,۵");
        // An algorithmic or an unknown system is ignored: no error, and the
        // language's own digits are written.
        for tag in ["en-US-u-nu-roman", "en-US-u-nu-unknown"] {
            assert_eq!(fmt(tag, 1234567.89, &d), "1,234,567.89", "{tag}");
        }
        assert_eq!(fmt("fa-u-nu-roman", 1234.5, &d), "۱٬۲۳۴٫۵");
        assert_eq!(fmt("fa-u-nu-jpan", 1234.5, &d), "۱٬۲۳۴٫۵");
    }

    #[test]
    fn a_numbering_systems_signs_percent_and_exponent() {
        let d = Format::DEFAULT;
        assert_eq!(fmt("fa-u-nu-latn", -1234.5, &d), "\u{200e}\u{2212}1,234.5");
        assert_eq!(fmt("fa-u-nu-arab", -1234.5, &d), "\u{61c}-١٬٢٣٤٫٥");
        assert_eq!(fmt("en-US-u-nu-arab", -1234.5, &d), "\u{61c}-١٬٢٣٤٫٥");
        assert_eq!(
            fmt("en-US-u-nu-arabext", -1234.5, &d),
            "\u{200e}-\u{200e}۱٬۲۳۴٫۵"
        );
        // The marks French and Korean put before a sign, and Swedish's minus.
        assert_eq!(fmt("fr-u-nu-arab", -1.0, &d), "\u{61c}-١");
        assert_eq!(fmt("ko-u-nu-arab", -1.0, &d), "\u{200f}-١");
        assert_eq!(fmt("fr-u-nu-arabext", -1.0, &d), "\u{200e}-\u{200e}۱");
        assert_eq!(fmt("ko-u-nu-arabext", -1.0, &d), "\u{200e}-\u{200e}۱");
        assert_eq!(fmt("sv-u-nu-arab", -1.0, &d), "\u{61c}\u{2212}١");
        assert_eq!(
            fmt("sv-u-nu-arabext", -1.0, &d),
            "\u{200e}\u{2212}\u{200e}۱"
        );
        let plus = with(|f| f.sign = SignDisplay::Always);
        assert_eq!(fmt("fa-u-nu-latn", 5.0, &plus), "\u{200e}+5");
        assert_eq!(fmt("fa-u-nu-arab", 5.0, &plus), "\u{61c}+٥");
        assert_eq!(fmt("fr-u-nu-arab", 5.0, &plus), "\u{200f}+٥");
        assert_eq!(fmt("ko-u-nu-arab", 5.0, &plus), "\u{200f}+٥");
        assert_eq!(fmt("sv-u-nu-arabext", 5.0, &plus), "\u{200e}+\u{200e}۵");

        let percent = with(|f| {
            f.style = Style::Percent;
            f.rounding = Rounding::Fraction { min: 0, max: 0 };
        });
        assert_eq!(fmt("fa-u-nu-latn", 0.5, &percent), "50%");
        assert_eq!(fmt("fa-u-nu-beng", 0.5, &percent), "৫০%");
        // Persian with `arab` states its percent sign without root's mark.
        assert_eq!(fmt("fa-u-nu-arab", 0.5, &percent), "٥٠٪");
        assert_eq!(fmt("en-US-u-nu-arab", 0.5, &percent), "٥٠٪\u{61c}");
        assert_eq!(fmt("ru-u-nu-arab", 0.5, &percent), "٥٠٪\u{61c}");
        // Dutch puts a space before it; `arabext` keeps the language's spacing.
        assert_eq!(fmt("nl-u-nu-arab", 0.5, &percent), "٥٠\u{a0}٪\u{61c}");
        assert_eq!(fmt("de-DE-u-nu-arabext", 0.5, &percent), "۵۰\u{a0}٪");
        assert_eq!(fmt("sv-u-nu-arabext", 0.5, &percent), "۵۰\u{a0}٪");
        assert_eq!(fmt("en-US-u-nu-arabext", 0.5, &percent), "۵۰٪");

        let scientific = with(|f| f.notation = Notation::Scientific);
        assert_eq!(fmt("fa-u-nu-latn", 12345.0, &scientific), "1.235E4");
        assert_eq!(fmt("en-US-u-nu-beng", 12345.0, &scientific), "১.২৩৫E৪");
        assert_eq!(fmt("fa-u-nu-arab", 12345.0, &scientific), "١٫٢٣٥E٤");
        assert_eq!(fmt("en-US-u-nu-arab", 12345.0, &scientific), "١٫٢٣٥اس٤");
        assert_eq!(
            fmt("en-US-u-nu-arabext", 12345.0, &scientific),
            "۱٫۲۳۵×۱۰^۴"
        );
        assert_eq!(fmt("sv-u-nu-arab", 12345.0, &scientific), "١٫٢٣٥×۱۰^٤");
        assert_eq!(fmt("sv-u-nu-arabext", 12345.0, &scientific), "۱,۲۳۵×۱۰^۴");
        assert_eq!(
            fmt("fa-u-nu-latn", 1e-5, &scientific),
            "1E\u{200e}\u{2212}5"
        );
        assert_eq!(fmt("en-US-u-nu-arab", 1e-5, &scientific), "١اس\u{61c}-٥");

        // `arab` puts the currency after the number where Persian and Chinese
        // do not state otherwise. USD's two fraction digits are the
        // constructor's (`currency_digits`), set here by hand.
        let usd = with(|f| {
            f.style = Style::Currency {
                code: "USD".to_owned(),
                display: CurrencyDisplay::Symbol,
            };
            f.rounding = Rounding::Fraction { min: 2, max: 2 };
        });
        assert_eq!(fmt("fa-u-nu-latn", 1234.5, &usd), "\u{200e}$\u{a0}1,234.50");
        assert_eq!(fmt("fa-AF-u-nu-latn", 1234.5, &usd), "$\u{a0}1,234.50");
        assert_eq!(fmt("fa-u-nu-beng", 1234.5, &usd), "\u{200e}$\u{a0}১,২৩৪.৫০");
        assert_eq!(fmt("fa-u-nu-arab", 1234.5, &usd), "\u{200e}$١٬٢٣٤٫٥٠");
        assert_eq!(fmt("fa-AF-u-nu-arab", 1234.5, &usd), "\u{200e}$١٬٢٣٤٫٥٠");
        assert_eq!(fmt("en-US-u-nu-arab", 1234.5, &usd), "١٬٢٣٤٫٥٠\u{a0}$");
        assert_eq!(
            fmt("en-US-u-nu-arab", -1234.5, &usd),
            "\u{61c}-١٬٢٣٤٫٥٠\u{a0}$"
        );
        assert_eq!(fmt("en-US-u-nu-arabext", 1234.5, &usd), "$۱٬۲۳۴٫۵۰");
        assert_eq!(fmt("zh-u-nu-arab", 1234.5, &usd), "US$١٬٢٣٤٫٥٠");
        assert_eq!(fmt("zh-u-nu-arabext", 1234.5, &usd), "US$۱٬۲۳۴٫۵۰");
        assert_eq!(fmt("sv-u-nu-arab", 1234.5, &usd), "١\u{a0}٢٣٤٫٥٠\u{a0}US$");
        // Chinese as written in Taiwan states its own signs and keeps CLDR
        // root's currency after the number.
        assert_eq!(fmt("zh-TW-u-nu-arab", 1234.5, &usd), "١٬٢٣٤٫٥٠\u{a0}US$");
        assert_eq!(fmt("zh-TW-u-nu-arab", -1.0, &d), "-١");
        assert_eq!(fmt("zh-TW-u-nu-arabext", 5.0, &plus), "+\u{200e}۵");

        // Compact's rounding is the constructor's default for it.
        let compact = with(|f| {
            f.notation = Notation::Compact { long: false };
            f.rounding = Rounding::Both {
                min_fraction: 0,
                max_fraction: 0,
                min_significant: 1,
                max_significant: 2,
                more: true,
            };
        });
        assert_eq!(fmt("en-US-u-nu-arab", 1234567.0, &compact), "١٫٢M");
        assert_eq!(fmt("fa-u-nu-latn", 1234567.0, &compact), "1.2\u{a0}میلیون");
        // What is not a number stays the language's.
        assert_eq!(fmt("fa-u-nu-latn", f64::NAN, &d), "ناعدد");
        assert_eq!(fmt("fa-u-nu-arab", f64::NAN, &d), "ناعدد");
        assert_eq!(fmt("en-US-u-nu-arab", f64::NAN, &d), "NaN");
        assert_eq!(fmt("fa-u-nu-latn", f64::INFINITY, &d), "∞");
    }

    /// The bidi mark at a sign's or the percent sign's end is a literal
    /// part of its own, before or after it, as browsers write the parts.
    #[test]
    fn a_signs_mark_is_a_part_of_its_own() {
        let parts = |tag: &str, x: f64, f: &Format| -> Vec<(&'static str, String)> {
            let locale = resolve(&[tag.to_owned()], "en-US");
            format(&Value::from_f64(x), f, &locale.numbers)
                .into_iter()
                .map(|p| (p.kind, p.value))
                .collect()
        };
        let s = str::to_owned;
        assert_eq!(
            parts("sv-u-nu-arabext", -1.0, &Format::DEFAULT),
            [
                ("literal", s("\u{200e}")),
                ("minusSign", s("\u{2212}")),
                ("literal", s("\u{200e}")),
                ("integer", s("۱")),
            ]
        );
        let percent = with(|f| {
            f.style = Style::Percent;
            f.rounding = Rounding::Fraction { min: 0, max: 0 };
        });
        assert_eq!(
            parts("en-US-u-nu-arab", 0.5, &percent),
            [
                ("integer", s("٥٠")),
                ("percentSign", s("٪")),
                ("literal", s("\u{61c}")),
            ]
        );
        assert_eq!(
            parts("nl-u-nu-arab", 0.5, &percent),
            [
                ("integer", s("٥٠")),
                ("literal", s("\u{a0}")),
                ("percentSign", s("٪")),
                ("literal", s("\u{61c}")),
            ]
        );
        let scientific = with(|f| f.notation = Notation::Scientific);
        assert_eq!(
            parts("en-US-u-nu-arab", 1e-5, &scientific),
            [
                ("integer", s("١")),
                ("exponentSeparator", s("اس")),
                ("literal", s("\u{61c}")),
                ("exponentMinusSign", s("-")),
                ("exponentInteger", s("٥")),
            ]
        );
    }

    /// The currency's mark is a part of its own before the symbol, as
    /// browsers write it: Persian has one, Dari and English none.
    #[test]
    fn the_currencys_mark_is_a_part_of_its_own() {
        let money = with(|f| {
            f.style = Style::Currency {
                code: "USD".to_owned(),
                display: CurrencyDisplay::Symbol,
            };
            f.rounding = Rounding::Fraction { min: 2, max: 2 };
        });
        let parts = |tag: &str| -> Vec<(&str, String)> {
            let locale = resolve(&[tag.to_owned()], "en-US");
            format(&Value::from_f64(1234.5), &money, &locale.numbers)
                .into_iter()
                .map(|p| (p.kind, p.value))
                .collect()
        };
        let s = str::to_owned;
        assert_eq!(
            parts("fa-IR"),
            [
                ("literal", s("\u{200e}")),
                ("currency", s("$")),
                ("integer", s("۱")),
                ("group", s("٬")),
                ("integer", s("۲۳۴")),
                ("decimal", s("٫")),
                ("fraction", s("۵۰")),
            ]
        );
        assert_eq!(
            parts("fa-AF"),
            [
                ("currency", s("$")),
                ("literal", s("\u{a0}")),
                ("integer", s("۱")),
                ("group", s("٬")),
                ("integer", s("۲۳۴")),
                ("decimal", s("٫")),
                ("fraction", s("۵۰")),
            ]
        );
        assert_eq!(
            parts("en-US"),
            [
                ("currency", s("$")),
                ("integer", s("1")),
                ("group", s(",")),
                ("integer", s("234")),
                ("decimal", s(".")),
                ("fraction", s("50")),
            ]
        );
    }

    #[test]
    fn signs_display_as_asked() {
        let sign = |s| with(|f| f.sign = s);
        assert_eq!(fmt("en-US", 5.0, &sign(SignDisplay::Always)), "+5");
        assert_eq!(fmt("en-US", 0.0, &sign(SignDisplay::Always)), "+0");
        assert_eq!(fmt("en-US", 0.0, &sign(SignDisplay::ExceptZero)), "0");
        assert_eq!(fmt("en-US", -5.0, &sign(SignDisplay::ExceptZero)), "-5");
        assert_eq!(fmt("en-US", -5.0, &sign(SignDisplay::Never)), "5");
        assert_eq!(fmt("en-US", -0.0, &sign(SignDisplay::Negative)), "0");
        // NaN has no sign to except, as zero has none (ECMA-402 treats it
        // as zero for `exceptZero`); `always` still writes one.
        assert_eq!(
            fmt("en-US", f64::NAN, &sign(SignDisplay::ExceptZero)),
            "NaN"
        );
        assert_eq!(fmt("en-US", f64::NAN, &sign(SignDisplay::Always)), "+NaN");
        assert_eq!(fmt("en-US", f64::NAN, &sign(SignDisplay::Negative)), "NaN");
        assert_eq!(
            fmt("en-US", f64::INFINITY, &sign(SignDisplay::ExceptZero)),
            "+∞"
        );
        assert_eq!(fmt("sv-SE", -5.0, &Format::DEFAULT), "\u{2212}5");
    }

    #[test]
    fn percents_currencies_and_units() {
        let percent = with(|f| {
            f.style = Style::Percent;
            f.rounding = Rounding::Fraction { min: 0, max: 0 };
        });
        assert_eq!(fmt("en-US", 0.256, &percent), "26%");
        assert_eq!(fmt("de-DE", 0.256, &percent), "26\u{a0}%");
        assert_eq!(fmt("fr-FR", -0.5, &percent), "-50\u{a0}%");
        let usd = money("USD", CurrencyDisplay::Symbol);
        assert_eq!(fmt("en-US", 1234.5, &usd), "$1,234.50");
        assert_eq!(fmt("en-US", -3.0, &usd), "-$3.00");
        assert_eq!(fmt("en-GB", 3.0, &usd), "US$3.00");
        assert_eq!(fmt("de-DE", 1234.5, &usd), "1.234,50\u{a0}$");
        let eur = money("EUR", CurrencyDisplay::Symbol);
        assert_eq!(fmt("de-DE", 1234.5, &eur), "1.234,50\u{a0}€");
        assert_eq!(fmt("en-US", 1234.5, &eur), "€1,234.50");
        assert_eq!(
            fmt("ja-JP", 1234.0, &money("JPY", CurrencyDisplay::Symbol)),
            "￥1,234"
        );
        assert_eq!(
            fmt("zh-CN", 12.0, &money("CNY", CurrencyDisplay::Symbol)),
            "¥12.00"
        );
        assert_eq!(
            fmt("en-US", 12.0, &money("CNY", CurrencyDisplay::Symbol)),
            "CN¥12.00"
        );
        assert_eq!(
            fmt("en-US", 12.0, &money("USD", CurrencyDisplay::Code)),
            "USD\u{a0}12.00"
        );
        assert_eq!(
            fmt("en-US", 12.0, &money("CHF", CurrencyDisplay::Symbol)),
            "CHF\u{a0}12.00"
        );
        let unit = |unit: &str, display| {
            with(|f| {
                f.style = Style::Unit {
                    unit: unit.to_owned(),
                    display,
                }
            })
        };
        assert_eq!(
            fmt("en-US", 12.0, &unit("kilometer", UnitDisplay::Short)),
            "12 km"
        );
        assert_eq!(
            fmt("en-US", 1.0, &unit("hour", UnitDisplay::Long)),
            "1 hour"
        );
        assert_eq!(
            fmt("en-US", 2.0, &unit("hour", UnitDisplay::Long)),
            "2 hours"
        );
        assert_eq!(
            fmt("en-US", 30.0, &unit("percent", UnitDisplay::Short)),
            "30%"
        );
    }

    /// Units in other languages, as browsers write them (CLDR): each
    /// language's words and spacing, the pattern picked by its plural
    /// rules.
    #[test]
    fn units_in_the_languages_words() {
        let unit = |unit: &str, display| {
            with(|f| {
                f.style = Style::Unit {
                    unit: unit.to_owned(),
                    display,
                }
            })
        };
        use UnitDisplay::{Long, Narrow, Short};
        for (tag, name, display, x, expected) in [
            ("zh-CN", "hour", Long, 1.0, "1小时"),
            ("zh-CN", "minute", Long, 5.0, "5分钟"),
            ("zh-CN", "second", Short, 30.0, "30秒"),
            ("zh-CN", "millisecond", Narrow, 250.0, "250ms"),
            ("zh-CN", "day", Long, 3.0, "3天"),
            ("zh-CN", "kilometer-per-hour", Long, 60.0, "每小时60公里"),
            ("zh-TW", "hour", Long, 2.0, "2 小時"),
            ("zh-TW", "celsius", Long, -5.0, "攝氏 -5 度"),
            ("ja-JP", "hour", Long, 1.0, "1 時間"),
            ("ja-JP", "hour", Narrow, 1.0, "1h"),
            ("ja-JP", "minute", Narrow, 5.0, "5m"),
            ("ja-JP", "second", Narrow, 30.0, "30s"),
            ("ja-JP", "week", Short, 2.0, "2 週間"),
            ("ja-JP", "year", Long, 3.0, "3 年"),
            ("de-DE", "hour", Long, 1.0, "1 Stunde"),
            ("de-DE", "hour", Long, 2.0, "2 Stunden"),
            ("de-DE", "hour", Long, 1.5, "1,5 Stunden"),
            ("de-DE", "hour", Short, 2.0, "2 Std."),
            ("de-DE", "day", Long, 1.0, "1 Tag"),
            ("de-DE", "day", Long, 4.0, "4 Tage"),
            ("de-DE", "percent", Short, 5.0, "5\u{a0}%"),
            ("ru-RU", "percent", Narrow, 5.0, "5\u{a0}%"),
            ("ru-RU", "hour", Long, 1.0, "1 час"),
            ("ru-RU", "hour", Long, 2.0, "2 часа"),
            ("ru-RU", "hour", Long, 5.0, "5 часов"),
            ("ru-RU", "hour", Long, 21.0, "21 час"),
            ("ru-RU", "hour", Long, 1.5, "1,5 часа"),
            ("ru-RU", "minute", Short, 5.0, "5 мин"),
            ("ru-RU", "day", Long, 11.0, "11 дней"),
            ("ru-RU", "year", Long, 3.0, "3 года"),
            ("tr-TR", "percent", Short, -5.0, "-%5"),
            ("tr-TR", "hour", Narrow, 1.0, "1 sa"),
            ("tr-TR", "hour", Narrow, 2.0, "2s"),
            ("fr-FR", "hour", Long, 1.5, "1,5\u{a0}heure"),
            ("es-ES", "hour", Long, 1.0, "1 hora"),
            ("en-GB", "meter", Long, 2.0, "2 metres"),
            ("en-US", "meter", Long, 2.0, "2 meters"),
        ] {
            assert_eq!(
                fmt(tag, x, &unit(name, display)),
                expected,
                "{tag} {name} {display:?} {x}"
            );
        }
        // Plural rules read the digits shown: `1.0 hours`, `1,0 hora`.
        let one_decimal = |name: &str| {
            with(|f| {
                f.style = Style::Unit {
                    unit: name.to_owned(),
                    display: Long,
                };
                f.rounding = Rounding::Fraction { min: 1, max: 1 };
            })
        };
        assert_eq!(fmt("en-US", 1.0, &one_decimal("hour")), "1.0 hours");
        assert_eq!(fmt("es-ES", 1.0, &one_decimal("hour")), "1,0 hora");
        assert_eq!(fmt("ru-RU", 1.0, &one_decimal("hour")), "1,0 часа");
    }

    /// A currency's default digits are CLDR's, as browsers format them
    /// (Node 26, ICU 78.3): the codes whose digits are not two, and where
    /// CLDR differs from ISO 4217's minor units (`IQD`).
    #[test]
    fn currencies_default_to_cldr_digits() {
        for (code, expected) in [
            // Four.
            ("CLF", "CLF\u{a0}1,234.5000"),
            ("UYW", "UYW\u{a0}1,234.5000"),
            // Three.
            ("KWD", "KWD\u{a0}1,234.500"),
            // Two: CLDR's default.
            ("USD", "$1,234.50"),
            // None. HUF's two cash digits (in fives) are not formatted.
            ("JPY", "¥1,235"),
            ("AFN", "AFN\u{a0}1,235"),
            ("ALL", "ALL\u{a0}1,235"),
            ("BIF", "BIF\u{a0}1,235"),
            ("COP", "COP\u{a0}1,235"),
            ("HUF", "HUF\u{a0}1,235"),
            ("IDR", "IDR\u{a0}1,235"),
            ("IQD", "IQD\u{a0}1,235"),
            ("IRR", "IRR\u{a0}1,235"),
            ("KPW", "KPW\u{a0}1,235"),
            ("LAK", "LAK\u{a0}1,235"),
            ("LBP", "LBP\u{a0}1,235"),
            ("MGA", "MGA\u{a0}1,235"),
            ("MMK", "MMK\u{a0}1,235"),
            ("SOS", "SOS\u{a0}1,235"),
            ("SYP", "SYP\u{a0}1,235"),
            ("UYI", "UYI\u{a0}1,235"),
            ("YER", "YER\u{a0}1,235"),
        ] {
            assert_eq!(
                fmt("en-US", 1234.5, &money(code, CurrencyDisplay::Symbol)),
                expected,
                "{code}"
            );
        }
        // `CFPF`, XPF's symbol in CLDR, is not this formatter's: by its code.
        assert_eq!(
            fmt("en-US", 1234.5, &money("XPF", CurrencyDisplay::Code)),
            "XPF\u{a0}1,235"
        );
    }

    /// A currency's symbol is its locale's from CLDR 49, by language and
    /// region (`nsh-i18n`'s `currencies.py`), and the space beside it
    /// comes from the currency pattern: Indonesian's `¤#,##0.00` spaces
    /// `Rp` from the digits but not `US$` or `€`. Every expected string
    /// is what Node 26 (ICU 78.3) writes (#4645).
    #[test]
    fn currency_symbols_follow_cldr_49() {
        use CurrencyDisplay::{NarrowSymbol, Symbol};
        for (tag, code, display, expected) in [
            ("es", "USD", Symbol, "1234,50\u{a0}US$"),
            ("es-ES", "USD", Symbol, "1234,50\u{a0}US$"),
            ("es-MX", "USD", Symbol, "USD\u{a0}1,234.50"),
            ("es-419", "USD", Symbol, "USD\u{a0}1,234.50"),
            ("fr", "USD", Symbol, "1\u{202f}234,50\u{a0}$US"),
            ("fr-FR", "USD", Symbol, "1\u{202f}234,50\u{a0}$US"),
            ("fr-CH", "USD", Symbol, "1'234.50\u{a0}$US"),
            ("it", "USD", Symbol, "1234,50\u{a0}USD"),
            ("it-IT", "USD", Symbol, "1234,50\u{a0}USD"),
            ("it-CH", "USD", Symbol, "USD\u{a0}1234.50"),
            ("pl", "USD", Symbol, "1234,50\u{a0}USD"),
            ("ko", "USD", Symbol, "US$1,234.50"),
            ("ko-KR", "USD", Symbol, "US$1,234.50"),
            ("nl", "USD", Symbol, "US$\u{a0}1.234,50"),
            ("nl-NL", "USD", Symbol, "US$\u{a0}1.234,50"),
            ("en-IN", "USD", Symbol, "$1,234.50"),
            ("en-AU", "USD", Symbol, "USD\u{a0}1,234.50"),
            ("en-MX", "USD", Symbol, "$1,234.50"),
            ("id", "USD", Symbol, "US$1.234,50"),
            ("id", "EUR", Symbol, "€1.234,50"),
            ("id", "IDR", Symbol, "Rp\u{a0}1.235"),
            ("en-GB", "JPY", Symbol, "JP¥1,235"),
            ("en-CA", "JPY", Symbol, "JP¥1,235"),
            ("en-AU", "JPY", Symbol, "JPY\u{a0}1,235"),
            ("de", "JPY", Symbol, "1.235\u{a0}¥"),
            ("fr", "JPY", Symbol, "1\u{202f}235\u{a0}JPY"),
            ("es", "JPY", Symbol, "1235\u{a0}JPY"),
            ("it", "JPY", Symbol, "1235\u{a0}JPY"),
            ("ko", "JPY", Symbol, "JP¥1,235"),
            ("zh", "JPY", Symbol, "JP¥1,235"),
            ("zh-TW", "JPY", Symbol, "¥1,235"),
            ("hi", "JPY", Symbol, "JP¥1,235"),
            ("ru", "JPY", Symbol, "1\u{a0}235\u{a0}¥"),
            ("vi", "JPY", Symbol, "1.235\u{a0}¥"),
            ("th", "JPY", Symbol, "¥1,235"),
            ("pt", "JPY", Symbol, "JP¥\u{a0}1.235"),
            ("en", "PHP", Symbol, "₱1,234.50"),
            ("en-PH", "PHP", Symbol, "₱1,234.50"),
            ("de", "PHP", Symbol, "1.234,50\u{a0}PHP"),
            ("fr", "PHP", Symbol, "1\u{202f}234,50\u{a0}PHP"),
            ("es-MX", "PHP", Symbol, "PHP\u{a0}1,234.50"),
            ("ja", "PHP", Symbol, "PHP\u{a0}1,234.50"),
            ("zh", "PHP", Symbol, "PHP\u{a0}1,234.50"),
            ("zh-HK", "PHP", Symbol, "PHP\u{a0}1,234.50"),
            ("ko", "PHP", Symbol, "PHP\u{a0}1,234.50"),
            ("nl", "PHP", Symbol, "PHP\u{a0}1.234,50"),
            ("pl", "PHP", Symbol, "1234,50\u{a0}PHP"),
            ("pt", "PHP", Symbol, "PHP\u{a0}1.234,50"),
            ("ru", "PHP", Symbol, "1\u{a0}234,50\u{a0}PHP"),
            ("sv", "PHP", Symbol, "1\u{a0}234,50\u{a0}PHP"),
            ("tr", "PHP", Symbol, "PHP\u{a0}1.234,50"),
            ("vi", "PHP", Symbol, "1.234,50\u{a0}PHP"),
            ("zh-TW", "KRW", Symbol, "￦1,235"),
            ("zh-HK", "TWD", Symbol, "NT$1,234.50"),
            ("en-SG", "SGD", Symbol, "$1,234.50"),
            ("zh-SG", "SGD", Symbol, "$1,234.50"),
            ("zh-SG", "CNY", Symbol, "CN¥1,234.50"),
            ("fr-CH", "CHF", Symbol, "1'234.50\u{a0}CHF"),
            ("es-CO", "COP", Symbol, "$\u{a0}1.235"),
            ("es-CO", "USD", Symbol, "US$\u{a0}1.234,50"),
            ("en", "USD", NarrowSymbol, "$1,234.50"),
            ("fr", "CAD", NarrowSymbol, "1\u{202f}234,50\u{a0}$"),
            ("ja", "JPY", NarrowSymbol, "￥1,235"),
            ("zh-TW", "CNY", NarrowSymbol, "¥1,234.50"),
        ] {
            assert_eq!(
                fmt(tag, 1234.5, &money(code, display)),
                expected,
                "{tag} {code}"
            );
        }
        // A currency without a symbol in the data is written as its code.
        assert_eq!(
            fmt("en", 1234.5, &money("XPF", CurrencyDisplay::Symbol)),
            "XPF\u{a0}1,235"
        );
    }

    #[test]
    fn compact_and_scientific_notations() {
        let compact = with(|f| {
            f.notation = Notation::Compact { long: false };
            f.rounding = Rounding::Both {
                min_fraction: 0,
                max_fraction: 0,
                min_significant: 1,
                max_significant: 2,
                more: true,
            };
        });
        assert_eq!(fmt("en-US", 999.0, &compact), "999");
        assert_eq!(fmt("en-US", 1234.0, &compact), "1.2K");
        assert_eq!(fmt("en-US", 12345.0, &compact), "12K");
        assert_eq!(fmt("en-US", 123456.0, &compact), "123K");
        assert_eq!(fmt("en-US", 999999.0, &compact), "1M");
        assert_eq!(fmt("en-US", 1.5e9, &compact), "1.5B");
        assert_eq!(fmt("en-US", -2.5e6, &compact), "-2.5M");
        assert_eq!(fmt("en-US", 0.5, &compact), "0.5");
        assert_eq!(fmt("en-US", 2e15, &compact), "2000T");
        assert_eq!(fmt("de-DE", 1234.0, &compact), "1234");
        assert_eq!(fmt("de-DE", 1.5e6, &compact), "1,5\u{a0}Mio.");
        assert_eq!(fmt("zh-CN", 12345.0, &compact), "1.2万");
        assert_eq!(fmt("ja-JP", 1.5e8, &compact), "1.5億");
        let long = with(|f| {
            *f = compact.clone();
            f.notation = Notation::Compact { long: true };
        });
        assert_eq!(fmt("en-US", 1234.0, &long), "1.2 thousand");
        let scientific = with(|f| f.notation = Notation::Scientific);
        assert_eq!(fmt("en-US", 123456.0, &scientific), "1.235E5");
        assert_eq!(fmt("en-US", 0.00012, &scientific), "1.2E-4");
        assert_eq!(fmt("en-US", 9.9999, &scientific), "1E1");
        let engineering = with(|f| f.notation = Notation::Engineering);
        assert_eq!(fmt("en-US", 123456.0, &engineering), "123.456E3");
    }

    /// The rows of #4645: each language's default output, as Node 26
    /// (ICU 78.3, CLDR 48, which CLDR 49 agrees with) writes it.
    #[test]
    fn defaults_follow_cldr_49() {
        let percent = with(|f| {
            f.style = Style::Percent;
            f.rounding = Rounding::Fraction { min: 0, max: 0 };
        });
        let always = with(|f| {
            *f = percent.clone();
            f.sign = SignDisplay::Always;
        });
        let scientific = with(|f| f.notation = Notation::Scientific);
        let d = Format::DEFAULT;
        let euro = money("EUR", CurrencyDisplay::Symbol);
        let franc = money("CHF", CurrencyDisplay::Symbol);
        for (tag, x, f, expected) in [
            // Percent sign: position and spacing.
            ("tr", 0.5, &percent, "%50"),
            ("tr-TR", -0.5, &percent, "-%50"),
            ("tr", 0.5, &always, "+%50"),
            // `arab` takes root's pattern; `arabext` keeps Turkish's.
            ("tr-u-nu-arab", 0.5, &percent, "٥٠٪\u{61c}"),
            ("tr-u-nu-arabext", 0.5, &percent, "٪۵۰"),
            ("fr", 0.5, &percent, "50\u{a0}%"),
            ("fr-FR", 1234.5, &percent, "123\u{202f}450\u{a0}%"),
            ("de-CH", 0.5, &percent, "50%"),
            ("fr-CH", 0.5, &percent, "50%"),
            ("es-MX", 0.5, &percent, "50%"),
            ("es-US", 0.5, &percent, "50%"),
            ("es-419", 0.5, &percent, "50%"),
            // Scientific notation.
            ("sv", 12345.0, &scientific, "1,235×10^4"),
            ("sv-SE", -0.00012, &scientific, "\u{2212}1,2×10^\u{2212}4"),
            ("en-AU", 12345.0, &scientific, "1.235e4"),
            // NaN.
            ("ru", f64::NAN, &d, "не число"),
            ("ru-RU", f64::NAN, &d, "не число"),
            ("zh-TW", f64::NAN, &d, "非數值"),
            ("zh-HK", f64::NAN, &d, "非數值"),
            ("zh-MO", f64::NAN, &d, "非數值"),
            ("zh-Hant", f64::NAN, &d, "非數值"),
            ("zh-CN", f64::NAN, &d, "NaN"),
            // Grouping separators.
            ("it", 1234.5, &d, "1234,5"),
            ("it-IT", 12345.5, &d, "12.345,5"),
            ("de-CH", 1234.5, &d, "1'234.5"),
            ("fr-CH", 1234.5, &d, "1'234,5"),
            // `fr_CA.xml`'s `group` is a no-break space, not French's U+202F.
            ("fr-CA", 1234567.5, &d, "1\u{a0}234\u{a0}567,5"),
            ("fr-CA", 0.5, &percent, "50\u{a0}%"),
            ("fr-CA", 1234.5, &euro, "1\u{a0}234,50\u{a0}€"),
            ("it-CH", 1234.5, &d, "1234.5"),
            ("it-CH", 12345.5, &d, "12'345.5"),
            ("de-CH", 1234.5, &franc, "CHF\u{a0}1'234.50"),
            ("de-AT", 1234.5, &d, "1\u{a0}234,5"),
            ("de-AT", 1234.5, &euro, "€\u{a0}1.234,50"),
            ("de-AT", -1234567.5, &euro, "-€\u{a0}1.234.567,50"),
        ] {
            assert_eq!(fmt(tag, x, f), expected, "{tag} {x}");
        }
    }

    #[test]
    fn decimal_strings_parse_exactly() {
        let parse = |s| Value::parse(s).unwrap();
        let d = Format::DEFAULT;
        let locale = resolve(&[], "en-US");
        let text = |v: Value| -> String {
            format(&v, &d, &locale.numbers)
                .into_iter()
                .map(|p| p.value)
                .collect()
        };
        assert_eq!(
            text(parse("12345678901234567890")),
            "12,345,678,901,234,567,890"
        );
        assert_eq!(text(parse("-1.5e3")), "-1,500");
        assert_eq!(text(parse(".5")), "0.5");
        assert_eq!(text(parse("")), "0");
        assert_eq!(text(parse("  \t\n\u{feff} ")), "0");
        assert!(Value::parse("12a").is_none());
        assert!(Value::parse("+").is_none());
        assert!(Value::parse("-").is_none());
        assert!(Value::parse(".").is_none());
    }

    /// An exponent of any size is read without wrapping, and no short
    /// string is written out past [`MAX_POINT`] digits.
    #[test]
    fn decimal_strings_with_huge_exponents_are_infinite_or_zero() {
        let locale = resolve(&[], "en-US");
        let text = |s: &str, f: &Format| -> String {
            format(&Value::parse(s).unwrap(), f, &locale.numbers)
                .into_iter()
                .map(|p| p.value)
                .collect()
        };
        let d = Format::DEFAULT;
        let one = with(|f| f.rounding = Rounding::Significant { min: 1, max: 1 });
        for f in [&d, &one] {
            assert_eq!(text("1e2147483647", f), "∞");
            assert_eq!(text("-1e1000000000", f), "-∞");
            assert_eq!(text("1e99999999999999999999", f), "∞");
            assert_eq!(text("1e-2147483648", f), "0");
            assert_eq!(text("-1e-99999999999999999999", f), "-0");
            assert_eq!(text("0e2147483647", f), "0");
        }
        // Past a double's range, in full up to the limit.
        assert_eq!(text("1e1000", &d), format!("10{}", ",000".repeat(333)));
        assert!(matches!(Value::parse("1e9999"), Some(Value::Finite(_))));
        assert!(matches!(
            Value::parse("1e10000"),
            Some(Value::Infinite { negative: false })
        ));
        // A number as long as its own text is no expansion of it.
        let long = "7".repeat(20_000);
        assert!(matches!(Value::parse(&long), Some(Value::Finite(d)) if d.digits.len() == 20_000));
        for wrong in ["1e", "1e+", "1ex", "1e99999999999999999999x", "1e+-1"] {
            assert!(Value::parse(wrong).is_none(), "{wrong}");
        }
    }

    /// Significant-digit rounding magnitude follows ECMA-402 `ToRawPrecision`:
    /// carry-over across a power of ten increments `d.point`, making the
    /// significant rounding magnitude one power coarser.
    #[test]
    fn rounding_priority_uses_post_rounding_significant_magnitude() {
        let both = |min_f, max_f, min_s, max_s, more| {
            with(|f| {
                f.rounding = Rounding::Both {
                    min_fraction: min_f,
                    max_fraction: max_f,
                    min_significant: min_s,
                    max_significant: max_s,
                    more,
                };
            })
        };
        let strip = |mut f: Format| {
            f.strip_if_integer = true;
            f
        };

        let more_3 = both(2, 2, 3, 3, true);
        let less_3 = both(2, 2, 3, 3, false);
        assert_eq!(fmt("en-US", 9.999, &more_3), "10.00");
        assert_eq!(fmt("en-US", 9.999, &less_3), "10.0");
        assert_eq!(fmt("en-US", -9.999, &more_3), "-10.00");
        assert_eq!(fmt("en-US", -9.999, &less_3), "-10.0");

        let more_small = both(4, 4, 2, 2, true);
        let less_small = both(4, 4, 2, 2, false);
        assert_eq!(fmt("en-US", 0.00999, &more_small), "0.0100");
        assert_eq!(fmt("en-US", 0.00999, &less_small), "0.010");

        let more_hundred = both(1, 1, 3, 3, true);
        let less_hundred = both(1, 1, 3, 3, false);
        assert_eq!(fmt("en-US", 99.95, &more_hundred), "100.0");
        assert_eq!(fmt("en-US", 99.95, &less_hundred), "100");

        // Equal post-rounding magnitudes (`s == f == -1`) pick significant for
        // `morePrecision` and fraction for `lessPrecision`.
        assert_eq!(fmt("en-US", 9.999, &both(0, 1, 3, 3, true)), "10.0");
        assert_eq!(fmt("en-US", 9.999, &both(0, 1, 3, 3, false)), "10");

        // `trailingZeroDisplay: "stripIfInteger"` and standalone `Significant`.
        assert_eq!(fmt("en-US", 9.999, &strip(more_3)), "10");
        assert_eq!(fmt("en-US", 9.999, &strip(less_3)), "10");
        assert_eq!(fmt("en-US", 0.00999, &strip(more_small)), "0.0100");
        assert_eq!(fmt("en-US", 0.00999, &strip(less_small)), "0.010");

        let sig = with(|f| f.rounding = Rounding::Significant { min: 3, max: 3 });
        assert_eq!(fmt("en-US", 9.999, &sig), "10.0");
        assert_eq!(fmt("en-US", 9.999, &strip(sig)), "10");
    }

    /// Zero has exponent `0` (`point = 1`) in ECMA-402 `ToRawPrecision`, so
    /// its significant rounding magnitude is `1 - max_significant`.
    #[test]
    fn rounding_priority_uses_zero_significant_magnitude() {
        let both = |min_f, max_f, min_s, max_s, more| {
            with(|f| {
                f.rounding = Rounding::Both {
                    min_fraction: min_f,
                    max_fraction: max_f,
                    min_significant: min_s,
                    max_significant: max_s,
                    more,
                };
            })
        };
        let strip = |mut f: Format| {
            f.strip_if_integer = true;
            f
        };

        let more_zero = both(2, 2, 2, 2, true);
        let less_zero = both(2, 2, 2, 2, false);
        assert_eq!(fmt("en-US", 0.0, &more_zero), "0.00");
        assert_eq!(fmt("en-US", 0.0, &less_zero), "0.0");
        assert_eq!(fmt("en-US", -0.0, &more_zero), "-0.00");
        assert_eq!(fmt("en-US", -0.0, &less_zero), "-0.0");

        // Equal rounding magnitudes (`s == f == -1`) pick significant for
        // `morePrecision` and fraction for `lessPrecision`.
        assert_eq!(fmt("en-US", 0.0, &both(0, 1, 2, 2, true)), "0.0");
        assert_eq!(fmt("en-US", 0.0, &both(0, 1, 2, 2, false)), "0");

        // `trailingZeroDisplay: "stripIfInteger"` and standalone `Significant`.
        assert_eq!(fmt("en-US", 0.0, &strip(more_zero)), "0");
        assert_eq!(fmt("en-US", 0.0, &strip(less_zero)), "0");

        let sig = with(|f| f.rounding = Rounding::Significant { min: 3, max: 3 });
        assert_eq!(fmt("en-US", 0.0, &sig), "0.00");
        assert_eq!(fmt("en-US", -0.0, &sig), "-0.00");
        assert_eq!(fmt("en-US", 0.0, &strip(sig)), "0");
    }
}
