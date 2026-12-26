//! CSS value syntax shared by style strings and Tailwind classes: colors
//! (hex, `rgb()`, `hsl()`, `oklch()`, `oklab()`, named, and `color-mix()`
//! of any of them in `srgb`, `srgb-linear`, `xyz`, `oklab`, `oklch` or
//! `hsl`, as CSS Color 5 mixes), lengths, angles,
//! and the lists of `box-shadow`, `filter` and gradients. Lengths are
//! points: `px` and bare numbers are points, `rem` is 16 points.

use crate::{
    canvas::FillRule,
    effects::{ClipInset, ClipPath},
    element::MAX_EXPR_DEPTH,
    geometry::{Points, REM_SIZE, point},
    style::Color,
};

/// Points per `rem` in style strings.
pub(crate) const REM: f32 = 16.0;

/// Splits `s` at `sep` outside parentheses and brackets.
pub(crate) fn split_top(s: &str, sep: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    for (i, c) in s.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            c if c == sep && depth == 0 => {
                parts.push(s[start..i].trim());
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(s[start..].trim());
    parts
}

/// The whitespace-separated words of `s`, keeping functions (`rgb(0 0 0)`)
/// whole.
pub(crate) fn words(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start: Option<usize> = None;
    for (i, c) in s.char_indices() {
        match c {
            '(' | '[' => {
                depth += 1;
                start.get_or_insert(i);
            }
            ')' | ']' => depth -= 1,
            c if c.is_whitespace() && depth == 0 => {
                if let Some(st) = start.take() {
                    out.push(&s[st..i]);
                }
            }
            _ => {
                start.get_or_insert(i);
            }
        }
    }
    if let Some(st) = start {
        out.push(&s[st..]);
    }
    out
}

/// A number, with an optional `%` (as a fraction when `percent` is set).
pub(crate) fn number(s: &str) -> Option<f32> {
    s.trim().parse::<f32>().ok().filter(|n| n.is_finite())
}

/// `s` without the unit `unit` at its end, in any case (CSS units are
/// ASCII case-insensitive: `4PX` is `4px`).
pub(crate) fn strip_unit<'a>(s: &'a str, unit: &str) -> Option<&'a str> {
    let at = s.len().checked_sub(unit.len())?;
    let (number, suffix) = (s.get(..at)?, s.get(at..)?);
    suffix.eq_ignore_ascii_case(unit).then_some(number)
}

/// A length in points: `4`, `4px`, `0.5rem`, `1pt` (CSS's point, 4/3 of
/// a pixel).
pub(crate) fn length(s: &str) -> Option<f32> {
    let s = s.trim();
    if let Some(n) = strip_unit(s, "px") {
        return number(n);
    }
    if let Some(n) = strip_unit(s, "pt") {
        return number(n).map(|n| n * 4.0 / 3.0).filter(|n| n.is_finite());
    }
    if let Some(n) = strip_unit(s, "rem") {
        return number(n).map(|n| n * REM).filter(|n| n.is_finite());
    }
    number(s)
}

/// A length (in points) or a percentage (a fraction).
pub(crate) fn length_or_percent(s: &str) -> Option<DefiniteLength> {
    match s.trim().strip_suffix('%') {
        Some(p) => number(p).map(|p| percentage(p / 100.0).into()),
        None => length(s).map(|l| px(l).into()),
    }
}

/// An angle in degrees: `45deg`, `0.5turn`, `1rad`, `100grad`, `0`.
pub(crate) fn angle(s: &str) -> Option<f32> {
    let s = s.trim();
    if let Some(n) = strip_unit(s, "deg") {
        return number(n);
    }
    if let Some(n) = strip_unit(s, "grad") {
        return number(n).map(|n| n * 0.9);
    }
    if let Some(n) = strip_unit(s, "rad") {
        return number(n).map(f32::to_degrees).filter(|n| n.is_finite());
    }
    if let Some(n) = strip_unit(s, "turn") {
        return number(n).map(|n| n * 360.0).filter(|n| n.is_finite());
    }
    number(s).filter(|&n| n == 0.0)
}

/// A number or a percentage, as a factor: `1.2`, `120%`.
pub(crate) fn amount(s: &str) -> Option<f32> {
    match s.trim().strip_suffix('%') {
        Some(p) => number(p).map(|p| p / 100.0),
        None => number(s),
    }
}

// --- Flex -----------------------------------------------------------------

/// CSS's `flex` shorthand, `none | <grow> <shrink>? || <basis>` and the
/// keywords: its grow and shrink factors and its basis as written (`None`:
/// 0, which a shorthand without one sets). Factors are unitless numbers of
/// at least 0; a unitless 0 is a factor unless two came before it.
pub(crate) fn flex(s: &str) -> Option<(f32, f32, Option<&str>)> {
    let factor = |w: &str| number(w).filter(|n| *n >= 0.0);
    let w = words(s);
    Some(match w.as_slice() {
        ["none"] => (0.0, 0.0, Some("auto")),
        ["auto"] => (1.0, 1.0, Some("auto")),
        ["initial"] => (0.0, 1.0, Some("auto")),
        [a] => match factor(a) {
            Some(g) => (g, 1.0, None),
            None => (1.0, 1.0, Some(basis(a)?)),
        },
        [a, b] => match (factor(a), factor(b)) {
            (Some(g), Some(sh)) => (g, sh, None),
            (Some(g), None) => (g, 1.0, Some(basis(b)?)),
            (None, Some(g)) => (g, 1.0, Some(basis(a)?)),
            (None, None) => return None,
        },
        [a, b, c] => match (factor(a), factor(b), factor(c)) {
            // After two factors, a unitless 0 is the basis.
            (Some(g), Some(sh), Some(0.0)) => (g, sh, None),
            (Some(g), Some(sh), _) => (g, sh, Some(basis(c)?)),
            (None, Some(g), Some(sh)) => (g, sh, Some(basis(a)?)),
            _ => return None,
        },
        _ => return None,
    })
}

/// A `flex` word that can only be its basis: not a number (a unitless
/// one is a factor) and not a negative length.
fn basis(w: &str) -> Option<&str> {
    (number(w).is_none() && !w.starts_with('-')).then_some(w)
}

// --- Colors ---------------------------------------------------------------

/// Whether `s` is CSS's `currentColor` keyword (ASCII case insensitive, as
/// CSS keywords are).
pub(crate) fn is_current_color(s: &str) -> bool {
    s.trim().eq_ignore_ascii_case("currentcolor")
}

/// The spans of `s` that are the word `currentColor` (in any case), not
/// part of a longer name.
fn current_color_spans(s: &str) -> impl Iterator<Item = usize> + '_ {
    const WORD: &[u8] = b"currentcolor";
    let bytes = s.as_bytes();
    let name = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    (0..bytes.len().saturating_sub(WORD.len() - 1)).filter(move |&i| {
        bytes[i..i + WORD.len()].eq_ignore_ascii_case(WORD)
            && (i == 0 || !name(bytes[i - 1]))
            && bytes.get(i + WORD.len()).is_none_or(|&b| !name(b))
    })
}

/// Whether the value `s` writes `currentColor` somewhere in it (a
/// gradient's stop, a `color-mix()`, a shadow's color).
pub(crate) fn mentions_current_color(s: &str) -> bool {
    current_color_spans(s).next().is_some()
}

/// `s` with every `currentColor` in it written as `color`, to parse once
/// the color is known.
pub(crate) fn with_current_color(s: &str, color: Color) -> String {
    let hex = format!("#{:08x}", color.0);
    let mut out = String::with_capacity(s.len());
    let mut at = 0;
    for i in current_color_spans(s) {
        out.push_str(&s[at..i]);
        out.push_str(&hex);
        at = i + "currentcolor".len();
    }
    out.push_str(&s[at..]);
    out
}

/// Parses a CSS color.
pub(crate) fn color(s: &str) -> Option<Color> {
    color_in(s, 0)
}

/// Parses a CSS color inside `outer` color functions: one nested past
/// [`MAX_EXPR_DEPTH`] is no color, which bounds the recursion.
fn color_in(s: &str, outer: usize) -> Option<Color> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix('#') {
        return parse_hex(hex.as_bytes());
    }
    if let Some(open) = s.find('(') {
        let name = s[..open].trim().to_ascii_lowercase();
        let args = s[open + 1..].strip_suffix(')')?;
        if outer >= MAX_EXPR_DEPTH {
            return None;
        }
        return match name.as_str() {
            "rgb" | "rgba" => rgb(args),
            "hsl" | "hsla" => hsl(args),
            "oklch" => oklab(args, true),
            "oklab" => oklab(args, false),
            "color-mix" => color_mix(args, outer + 1),
            _ => None,
        };
    }
    let lower;
    let name = if s.bytes().any(|b| b.is_ascii_uppercase()) {
        lower = s.to_ascii_lowercase();
        lower.as_str()
    } else {
        s
    };
    if name == "transparent" {
        return Some(Color::TRANSPARENT);
    }
    crate::css_named::NAMED
        .binary_search_by(|(n, _)| (*n).cmp(name))
        .ok()
        .map(|i| Color(crate::css_named::NAMED[i].1))
}

#[inline]
fn hex_digit(b: u8) -> Option<u32> {
    match b {
        b'0'..=b'9' => Some((b - b'0') as u32),
        b'a'..=b'f' => Some((b - b'a' + 10) as u32),
        b'A'..=b'F' => Some((b - b'A' + 10) as u32),
        _ => None,
    }
}

fn parse_hex(hex: &[u8]) -> Option<Color> {
    let mut v = 0u32;
    for &b in hex {
        v = v << 4 | hex_digit(b)?;
    }
    Some(match hex.len() {
        3 | 4 => {
            // Expand each nibble: 0xabc -> 0xaabbcc.
            let (rgb, a) = if hex.len() == 3 {
                (v, 0xf)
            } else {
                (v >> 4, v & 0xf)
            };
            let r = (rgb >> 8) & 0xf;
            let g = (rgb >> 4) & 0xf;
            let b = rgb & 0xf;
            Color((r * 0x11) << 24 | (g * 0x11) << 16 | (b * 0x11) << 8 | (a * 0x11))
        }
        6 => Color(v << 8 | 0xff),
        8 => Color(v),
        _ => return None,
    })
}

/// The channels of a color function, either legacy (`1, 2, 3, 0.5`) or
/// modern (`1 2 3 / 50%`), and the alpha (1 when absent). In the modern
/// syntax a `none` is a missing component, which CSS Color 4 reads as 0.
fn channels(args: &str) -> Option<([&str; 3], f32)> {
    let (main, alpha) = match args.split_once('/') {
        Some((m, a)) => (m, Some(a.trim())),
        None => (args, None),
    };
    let legacy = main.contains(',');
    let alpha = alpha.map(|part| missing_as_zero(part, legacy));
    let parts: Vec<&str> = if legacy {
        main.split(',').map(str::trim).collect()
    } else {
        main.split_whitespace()
            .map(|part| missing_as_zero(part, legacy))
            .collect()
    };
    let (c, alpha) = match (parts.as_slice(), alpha) {
        ([a, b, c], alpha) => ([*a, *b, *c], alpha),
        ([a, b, c, d], None) => ([*a, *b, *c], Some(*d)),
        _ => return None,
    };
    let alpha = match alpha {
        Some(a) => amount(a)?.clamp(0.0, 1.0),
        None => 1.0,
    };
    Some((c, alpha))
}

/// `part`, or `0` for the `none` of a modern (space-separated) color.
fn missing_as_zero(part: &str, legacy: bool) -> &str {
    if !legacy && part.eq_ignore_ascii_case("none") {
        "0"
    } else {
        part
    }
}

fn rgb(args: &str) -> Option<Color> {
    let (c, a) = channels(args)?;
    let channel = |s: &str| -> Option<f32> {
        match s.strip_suffix('%') {
            Some(p) => number(p).map(|p| p / 100.0),
            None => number(s).map(|n| n / 255.0),
        }
    };
    Some(from_unit(channel(c[0])?, channel(c[1])?, channel(c[2])?, a))
}

fn hsl(args: &str) -> Option<Color> {
    let (c, a) = channels(args)?;
    let h = angle(c[0]).or_else(|| number(c[0]))?.rem_euclid(360.0);
    let pct = |s: &str| -> Option<f32> {
        number(s.strip_suffix('%').unwrap_or(s)).map(|v| (v / 100.0).clamp(0.0, 1.0))
    };
    let (s, l) = (pct(c[1])?, pct(c[2])?);
    let (r, g, b) = crate::color::hsl_to_rgb(h, s, l);
    Some(from_unit(r, g, b, a))
}

/// `oklch(L C H)` (`polar`) or `oklab(L a b)`, to sRGB with clamped
/// channels. CSS Color 4 clamps `L` to `[0, 1]` and negative `oklch`
/// chroma to `0` at parse time.
fn oklab(args: &str, polar: bool) -> Option<Color> {
    let (c, alpha) = channels(args)?;
    let l = match c[0].strip_suffix('%') {
        Some(p) => number(p)? / 100.0,
        None => number(c[0])?,
    }
    .clamp(0.0, 1.0);
    let (a, b) = if polar {
        let chroma = match c[1].strip_suffix('%') {
            Some(p) => number(p)? / 100.0 * 0.4,
            None => number(c[1])?,
        }
        .max(0.0);
        let h = angle(c[2]).or_else(|| number(c[2]))?.to_radians();
        (chroma * h.cos(), chroma * h.sin())
    } else {
        let axis = |s: &str| -> Option<f32> {
            match s.strip_suffix('%') {
                Some(p) => number(p).map(|p| p / 100.0 * 0.4),
                None => number(s),
            }
        };
        (axis(c[1])?, axis(c[2])?)
    };
    Some(oklab_to_color(l, a, b, alpha))
}

/// OKLab to sRGB (Björn Ottosson's matrices).
pub(crate) fn oklab_to_color(l: f32, a: f32, b: f32, alpha: f32) -> Color {
    let (r, g, b) = crate::color::oklab_to_rgb(l, a, b);
    from_unit(r, g, b, alpha)
}

fn from_unit(r: f32, g: f32, b: f32, a: f32) -> Color {
    use crate::color::byte;
    Color::rgba(byte(r), byte(g), byte(b), byte(a))
}

/// The color space `color-mix()` interpolates in.
#[derive(Clone, Copy, PartialEq)]
enum MixSpace {
    Srgb,
    /// Also `xyz`, `xyz-d65` and `xyz-d50`: they are linear transforms of
    /// linear sRGB, and a linear transform commutes with the (premultiplied)
    /// interpolation, so mixing in them gives the same color.
    SrgbLinear,
    Oklab,
    Oklch,
    Hsl,
}

/// How `color-mix()` interpolates a hue (CSS Color 4 "hue-interpolation").
#[derive(Clone, Copy, PartialEq)]
enum HueMethod {
    Shorter,
    Longer,
    Increasing,
    Decreasing,
}

/// A chroma (OKLCh) or saturation (HSL) below which the hue is powerless:
/// colors arrive packed to 8 bits, so a grey's chroma is float noise, not 0.
const ACHROMATIC: f32 = 1e-4;

/// `color-mix(in <space> [<hue-method> hue]?, <color> <pct>?, <color>
/// <pct>?)`, as CSS Color 5 defines it: percentages normalized (both
/// omitted 50 / 50, one omitted the rest of 100%, a sum other than 100%
/// scaled to it and a sum below 100% kept as an alpha factor), channels
/// interpolated with premultiplied alpha, a powerless hue taking the other
/// color's. `depth` is the color functions nested here, this one included.
fn color_mix(args: &str, depth: usize) -> Option<Color> {
    let [method, first, second] = mix_args(args, depth)?;
    let (space, hue) = mix_method(method)?;
    let (c1, p1) = mix_color(first, depth)?;
    let (c2, p2) = mix_color(second, depth)?;
    let (p1, p2) = match (p1, p2) {
        (None, None) => (0.5, 0.5),
        (Some(p1), None) => (p1, 1.0 - p1),
        (None, Some(p2)) => (1.0 - p2, p2),
        (Some(p1), Some(p2)) => (p1, p2),
    };
    let sum = p1 + p2;
    if sum <= 0.0 {
        return None;
    }
    let w1 = p1 / sum;
    let (out, alpha) = mix_coords(c1, c2, w1, space, hue);
    // A sum below 100% leaves the rest transparent.
    let alpha = alpha * sum.min(1.0);
    Some(from_mix_space(out, alpha, space))
}

/// `c1` and `c2` mixed in `space`, `w1` of `c1`: the coordinates and the
/// alpha, channels interpolated with premultiplied alpha, a powerless
/// hue taking the other color's.
fn mix_coords(
    c1: Color,
    c2: Color,
    w1: f32,
    space: MixSpace,
    hue: Option<HueMethod>,
) -> ([f32; 3], f32) {
    let (mut v1, a1, missing1) = to_mix_space(c1, space);
    let (mut v2, a2, missing2) = to_mix_space(c2, space);
    let alpha = a1 * w1 + a2 * (1.0 - w1);
    let hue_index = match space {
        MixSpace::Oklch => Some(2),
        MixSpace::Hsl => Some(0),
        _ => None,
    };
    let mut out = [0.0; 3];
    for i in 0..3 {
        out[i] = if hue_index == Some(i) {
            // A missing hue takes the other color's, so mixing with a grey
            // keeps the hue instead of sweeping from red (hue 0).
            match (missing1, missing2) {
                (true, false) => v1[i] = v2[i],
                (false, true) => v2[i] = v1[i],
                _ => {}
            }
            let (h1, h2) = fix_hues(v1[i], v2[i], hue.unwrap_or(HueMethod::Shorter));
            (h1 * w1 + h2 * (1.0 - w1)).rem_euclid(360.0)
        } else if alpha > 0.0 {
            (v1[i] * a1 * w1 + v2[i] * a2 * (1.0 - w1)) / alpha
        } else {
            v1[i] * w1 + v2[i] * (1.0 - w1)
        };
    }
    (out, alpha)
}

/// The three arguments of a `color-mix()` at nesting `depth`, split at the
/// commas outside parentheses and brackets; `None` for another count. Also
/// `None` once the parentheses open show functions past [`MAX_EXPR_DEPTH`],
/// which spares scanning a deep value once per level. This is only a
/// shortcut: unmatched closing ones lower the count, so [`color_in`] checks
/// the nesting itself.
fn mix_args(args: &str, depth: usize) -> Option<[&str; 3]> {
    let most = (MAX_EXPR_DEPTH - depth) as i32;
    let mut parts = [""; 3];
    let mut count = 0;
    let mut open = 0i32;
    let mut start = 0;
    for (i, b) in args.bytes().enumerate() {
        match b {
            b'(' | b'[' => {
                open += 1;
                if open > most {
                    return None;
                }
            }
            b')' | b']' => open -= 1,
            b',' if open == 0 => {
                // The last part is what follows the second comma.
                if count == 2 {
                    return None;
                }
                parts[count] = args[start..i].trim();
                count += 1;
                start = i + 1;
            }
            _ => {}
        }
    }
    parts[2] = args[start..].trim();
    (count == 2).then_some(parts)
}

/// `in <space> [<hue-method> hue]?`; a hue method only for polar spaces.
fn mix_method(s: &str) -> Option<(MixSpace, Option<HueMethod>)> {
    let lower = s.to_ascii_lowercase();
    let w: Vec<&str> = lower.split_whitespace().collect();
    let (space, rest) = match w.as_slice() {
        ["in", space, rest @ ..] => (*space, rest),
        _ => return None,
    };
    let space = match space {
        "srgb" => MixSpace::Srgb,
        "srgb-linear" | "xyz" | "xyz-d65" | "xyz-d50" => MixSpace::SrgbLinear,
        "oklab" => MixSpace::Oklab,
        "oklch" => MixSpace::Oklch,
        "hsl" => MixSpace::Hsl,
        _ => return None,
    };
    let hue = match rest {
        [] => None,
        [method, "hue"] if matches!(space, MixSpace::Oklch | MixSpace::Hsl) => {
            Some(match *method {
                "shorter" => HueMethod::Shorter,
                "longer" => HueMethod::Longer,
                "increasing" => HueMethod::Increasing,
                "decreasing" => HueMethod::Decreasing,
                _ => return None,
            })
        }
        _ => return None,
    };
    Some((space, hue))
}

/// `<color> <percentage>?` in either order; the percentage as a fraction,
/// only within `0%..=100%`. `depth` is the color functions around it.
fn mix_color(s: &str, depth: usize) -> Option<(Color, Option<f32>)> {
    let percent = |w: &str| -> Option<f32> {
        let p = number(w.strip_suffix('%')?)?;
        (0.0..=100.0).contains(&p).then_some(p / 100.0)
    };
    match words(s).as_slice() {
        [c] => Some((color_in(c, depth)?, None)),
        [a, b] if a.ends_with('%') => Some((color_in(b, depth)?, Some(percent(a)?))),
        [a, b] => Some((color_in(a, depth)?, Some(percent(b)?))),
        _ => None,
    }
}

/// A color's coordinates in `space` (the hue in degrees), its alpha, and
/// whether its hue is powerless (missing, in CSS's terms).
fn to_mix_space(c: Color, space: MixSpace) -> ([f32; 3], f32, bool) {
    use crate::color::{Rgba, rgb_to_oklab, srgb_to_linear};
    let rgba = Rgba::from(c);
    let v = match space {
        MixSpace::Srgb => [rgba.r, rgba.g, rgba.b],
        MixSpace::SrgbLinear => [
            srgb_to_linear(rgba.r),
            srgb_to_linear(rgba.g),
            srgb_to_linear(rgba.b),
        ],
        MixSpace::Oklab | MixSpace::Oklch => {
            let (l, a, b) = rgb_to_oklab(rgba);
            if space == MixSpace::Oklab {
                [l, a, b]
            } else {
                let chroma = a.hypot(b);
                let hue = b.atan2(a).to_degrees().rem_euclid(360.0);
                return ([l, chroma, hue], rgba.a, chroma < ACHROMATIC);
            }
        }
        MixSpace::Hsl => {
            let hsla = rgba.to_hsla();
            return (
                [hsla.h * 360.0, hsla.s, hsla.l],
                rgba.a,
                hsla.s < ACHROMATIC,
            );
        }
    };
    (v, rgba.a, false)
}

/// The mixed coordinates back to a packed sRGB color, channels clamped.
fn from_mix_space(v: [f32; 3], alpha: f32, space: MixSpace) -> Color {
    use crate::color::linear_to_srgb;
    match space {
        MixSpace::Srgb => from_unit(v[0], v[1], v[2], alpha),
        MixSpace::SrgbLinear => from_unit(
            linear_to_srgb(v[0]),
            linear_to_srgb(v[1]),
            linear_to_srgb(v[2]),
            alpha,
        ),
        MixSpace::Oklab => oklab_to_color(v[0], v[1], v[2], alpha),
        MixSpace::Oklch => {
            let h = v[2].to_radians();
            oklab_to_color(v[0], v[1] * h.cos(), v[1] * h.sin(), alpha)
        }
        MixSpace::Hsl => {
            let (r, g, b) = crate::color::hsl_to_rgb(v[0], v[1], v[2]);
            from_unit(r, g, b, alpha)
        }
    }
}

/// Two hues (degrees in `0..360`) adjusted so a straight interpolation
/// between them goes the way `method` asks (CSS Color 4 "hue-interpolation").
fn fix_hues(mut h1: f32, mut h2: f32, method: HueMethod) -> (f32, f32) {
    let d = h2 - h1;
    match method {
        HueMethod::Shorter if d > 180.0 => h1 += 360.0,
        HueMethod::Shorter if d < -180.0 => h2 += 360.0,
        HueMethod::Longer if 0.0 < d && d < 180.0 => h1 += 360.0,
        HueMethod::Longer if -180.0 < d && d <= 0.0 => h2 += 360.0,
        HueMethod::Increasing if h2 < h1 => h2 += 360.0,
        HueMethod::Decreasing if h1 < h2 => h1 += 360.0,
        _ => {}
    }
    (h1, h2)
}

impl Color {
    /// The color with its alpha multiplied by `factor`.
    pub fn with_alpha(self, factor: f32) -> Color {
        let a = ((self.0 & 0xff) as f32 * factor.clamp(0.0, 1.0)).round() as u32;
        Color(self.0 & 0xffff_ff00 | a)
    }
}

// --- Shadows, gradients, filters --------------------------------------------

use crate::{
    effects::{BoxShadow, ColorStop, Filter, Gradient, GradientKind, GradientSize},
    geometry::{DefiniteLength, Percentage, deg, percentage, px},
    style::ObjectPosition,
};

/// A `box-shadow` list (`none` is empty).
pub(crate) fn box_shadows(s: &str) -> Option<Vec<BoxShadow>> {
    Some(shadow_layers(s)?.into_iter().map(|(l, _)| l).collect())
}

/// A shadow list's layers, each with whether it names its color (else it
/// is black here, CSS's `currentColor` for a style to fill in).
pub(crate) fn shadow_layers(s: &str) -> Option<Vec<(BoxShadow, bool)>> {
    shadow_layers_inner(s, true)
}

fn shadow_layers_inner(s: &str, allow_inset_spread: bool) -> Option<Vec<(BoxShadow, bool)>> {
    let s = s.trim();
    if s.is_empty() || s == "none" {
        return Some(Vec::new());
    }
    split_top(s, ',')
        .into_iter()
        .map(|layer| shadow_layer(layer, allow_inset_spread))
        .collect()
}

/// A `text-shadow` list (`none` is empty): offsets, blur and color.
pub(crate) fn text_shadows(s: &str) -> Option<Vec<(crate::style::TextShadow, bool)>> {
    Some(
        shadow_layers_inner(s, false)?
            .into_iter()
            .map(|(l, colored)| {
                (
                    crate::style::TextShadow {
                        color: l.color,
                        offset_x: l.offset_x,
                        offset_y: l.offset_y,
                        radius: l.blur,
                    },
                    colored,
                )
            })
            .collect(),
    )
}

/// One shadow, `[inset] <x> <y> [<blur> [<spread>]] [<color>]` (words in
/// any order around the lengths), and whether it names its color. When
/// `allow_inset_spread` is false (`text-shadow` and `drop-shadow()`),
/// `inset` and a fourth `<spread>` length are rejected.
fn shadow_layer(s: &str, allow_inset_spread: bool) -> Option<(BoxShadow, bool)> {
    let mut shadow = BoxShadow {
        color: Color(0x0000_00ff),
        ..BoxShadow::default()
    };
    let mut lengths = Vec::with_capacity(4);
    let mut color_seen = false;
    for word in words(s) {
        if word == "inset" {
            if !allow_inset_spread || shadow.inset {
                return None;
            }
            shadow.inset = true;
        } else if let Some(l) = length(word) {
            lengths.push(l);
        } else if !color_seen && let Some(c) = color(word) {
            shadow.color = c;
            color_seen = true;
        } else {
            return None;
        }
    }
    match lengths.as_slice() {
        [x, y] => (shadow.offset_x, shadow.offset_y) = (px(*x), px(*y)),
        [x, y, blur] if *blur >= 0.0 => {
            (shadow.offset_x, shadow.offset_y, shadow.blur) = (px(*x), px(*y), px(*blur))
        }
        [x, y, blur, spread] if allow_inset_spread && *blur >= 0.0 => {
            (shadow.offset_x, shadow.offset_y, shadow.blur, shadow.spread) =
                (px(*x), px(*y), px(*blur), px(*spread))
        }
        _ => return None,
    }
    Some((shadow, color_seen))
}

/// A `background-image` list of gradients (`none` is empty).
pub(crate) fn gradients(s: &str) -> Option<Vec<Gradient>> {
    let s = s.trim();
    if s.is_empty() || s == "none" {
        return Some(Vec::new());
    }
    split_top(s, ',').into_iter().map(gradient).collect()
}

/// `linear-gradient(...)`, `radial-gradient(...)`, `conic-gradient(...)`
/// (and their `repeating-` forms).
pub(crate) fn gradient(s: &str) -> Option<Gradient> {
    let s = s.trim();
    let open = s.find('(')?;
    let name = s[..open].trim();
    let args = s[open + 1..].strip_suffix(')')?;
    let (repeating, base) = match name.strip_prefix("repeating-") {
        Some(b) => (true, b),
        None => (false, name),
    };
    let parts = split_top(args, ',');
    let mut parts = parts.as_slice();
    let mut kind = match base {
        "linear-gradient" => GradientKind::Linear { angle: deg(180.0) },
        "radial-gradient" => GradientKind::Radial {
            circle: false,
            size: GradientSize::FarthestCorner,
            x: percentage(0.5),
            y: percentage(0.5),
        },
        "conic-gradient" => GradientKind::Conic {
            from: deg(0.0),
            x: percentage(0.5),
            y: percentage(0.5),
        },
        _ => return None,
    };
    // The first argument configures the gradient when it is not a stop:
    // its geometry and how its colors mix (`in oklab`).
    let mut interpolation = Interpolation::SRGB;
    let mut explicit = false;
    if let Some(first) = parts.first() {
        let first = first.trim();
        // `to right in oklab` or `in oklab to right`: CSS takes both orders.
        let (geometry, method) = match interpolation_at(first) {
            Some(i) => {
                let end = method_end(&first[i..]) + i;
                let geometry = format!("{} {}", &first[..i], &first[end..]);
                (geometry, Some(&first[i..end]))
            }
            None => (first.to_string(), None),
        };
        if let Some(method) = method {
            let (space, hue) = mix_method(method)?;
            interpolation = Interpolation { space, hue };
            explicit = true;
        }
        let configured = configure(&mut kind, geometry.trim());
        if method.is_some() && !configured {
            return None;
        }
        if configured {
            parts = &parts[1..];
        }
    }
    let conic = matches!(kind, GradientKind::Conic { .. });
    let mut stops = Vec::with_capacity(parts.len());
    let mut modern = false;
    for part in parts {
        let w = words(part);
        let (c, positions) = w.split_first()?;
        let color = color(c)?;
        modern |= !is_legacy_color(c);
        // A stop takes up to two positions (`red 0 10px`: a band of one
        // color).
        if positions.len() > 2 {
            return None;
        }
        if positions.is_empty() {
            stops.push(ColorStop {
                color,
                position: None,
            });
        }
        for p in positions {
            stops.push(ColorStop {
                color,
                position: Some(stop_position(p, conic)?),
            });
        }
    }
    if stops.is_empty() {
        return None;
    }
    let single_stop = stops.len() == 1;
    if single_stop {
        let only = stops[0];
        stops.push(only);
    }
    // Without a method, CSS mixes in Oklab unless every color is a legacy
    // sRGB one.
    if !explicit && modern {
        interpolation = Interpolation::OKLAB;
    }
    Some(Gradient {
        kind,
        stops: if single_stop {
            stops
        } else {
            interpolate_stops(stops, interpolation)
        },
        repeating,
    })
}

/// Whether the CSS color `s` is a legacy sRGB color (hex, `rgb()`,
/// `hsl()`, `hwb()`, a name), which CSS mixes in sRGB where no
/// interpolation method is given, and in Oklab otherwise.
pub(crate) fn is_legacy_color(s: &str) -> bool {
    let s = s.trim().to_ascii_lowercase();
    !["oklch(", "oklab(", "lab(", "lch(", "color(", "color-mix("]
        .iter()
        .any(|p| s.starts_with(p))
}

/// Where `arg` (a gradient's first argument) says `in <space>`, outside
/// parentheses (keywords in any case, as CSS's).
fn interpolation_at(arg: &str) -> Option<usize> {
    let mut depth = 0i32;
    for (i, c) in arg.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ if depth == 0
                && arg[i..].get(..3).is_some_and(|w| {
                    w.as_bytes()[..2].eq_ignore_ascii_case(b"in")
                        && w.ends_with(char::is_whitespace)
                })
                && (i == 0 || arg[..i].ends_with(char::is_whitespace)) =>
            {
                return Some(i);
            }
            _ => {}
        }
    }
    None
}

/// The length of the `<color-interpolation-method>` `s` starts with: `in`,
/// the space, and `<method> hue` when it follows.
fn method_end(s: &str) -> usize {
    let mut words = Vec::with_capacity(4);
    let mut word = None;
    for (i, c) in s.char_indices().chain([(s.len(), ' ')]) {
        match (c.is_whitespace(), word) {
            (false, None) => word = Some(i),
            (true, Some(start)) => {
                words.push((start, i));
                word = None;
                if words.len() == 4 {
                    break;
                }
            }
            _ => {}
        }
    }
    let text = |n: usize| words.get(n).map(|&(a, b)| s[a..b].to_ascii_lowercase());
    let hue = matches!(
        text(2).as_deref(),
        Some("shorter" | "longer" | "increasing" | "decreasing")
    ) && text(3).as_deref() == Some("hue");
    match (hue, words.get(1)) {
        (true, _) => words[3].1,
        (false, Some(&(_, end))) => end,
        (false, None) => s.len(),
    }
}

/// How a gradient's colors mix between its stops (CSS's
/// `<color-interpolation-method>`).
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Interpolation {
    space: MixSpace,
    hue: Option<HueMethod>,
}

impl Interpolation {
    /// In sRGB, what the platforms draw: CSS's for legacy colors.
    pub(crate) const SRGB: Interpolation = Interpolation {
        space: MixSpace::Srgb,
        hue: None,
    };
    /// In Oklab, Tailwind's for every gradient utility (`in oklab`).
    pub(crate) const OKLAB: Interpolation = Interpolation {
        space: MixSpace::Oklab,
        hue: None,
    };

    /// `t` of the way from `a` to `b`.
    fn mix(self, a: Color, b: Color, t: f32) -> Color {
        let (v, alpha) = mix_coords(a, b, 1.0 - t, self.space, self.hue);
        from_mix_space(v, alpha, self.space)
    }
}

/// `stops` mixed in `method`, as the platforms draw: they interpolate in
/// sRGB, so between each two stops placed in the same unit (two fractions
/// of the line, two lengths; unplaced ones are spread as CSS spreads them
/// first, when every placed one is a fraction) stops sampled in `method`
/// are inserted where the sRGB segments would leave the curve by more than
/// about one 8-bit step, at most 32 segments per pair.
pub(crate) fn interpolate_stops(
    mut stops: Vec<ColorStop>,
    method: Interpolation,
) -> Vec<ColorStop> {
    if method == Interpolation::SRGB {
        return stops;
    }
    // Equal chromatic stops with `longer hue` sweep 360° around the hue wheel
    // (CSS Color 4), whereas achromatic stops keep the same color at the midpoint.
    let needs_mix = |a: Color, b: Color| {
        a != b || (method.hue == Some(HueMethod::Longer) && method.mix(a, b, 0.5) != a)
    };
    if stops.windows(2).all(|w| !needs_mix(w[0].color, w[1].color)) {
        return stops;
    }
    spread_positions(&mut stops);
    let mut out = Vec::with_capacity(stops.len() * 4);
    for (i, &stop) in stops.iter().enumerate() {
        out.push(stop);
        let Some(&next) = stops.get(i + 1) else {
            break;
        };
        let rem = crate::geometry::REM_SIZE;
        let place = match (stop.position, next.position) {
            (Some(DefiniteLength::Fraction(a)), Some(DefiniteLength::Fraction(b))) if b.0 > a.0 => {
                Some((a.0, b.0, true))
            }
            (Some(DefiniteLength::Absolute(a)), Some(DefiniteLength::Absolute(b))) => {
                let (a, b) = (a.to_points(rem).0, b.to_points(rem).0);
                (b > a).then_some((a, b, false))
            }
            // `stop_position` normalizes `0` / `0px` to `Fraction(0.0)`, which
            // is also `0px` when paired with an absolute length stop.
            (Some(DefiniteLength::Fraction(a)), Some(DefiniteLength::Absolute(b)))
                if a.0 == 0.0 =>
            {
                let b = b.to_points(rem).0;
                (b > 0.0).then_some((0.0, b, false))
            }
            (Some(DefiniteLength::Absolute(a)), Some(DefiniteLength::Fraction(b)))
                if b.0 == 0.0 =>
            {
                let a = a.to_points(rem).0;
                (0.0 > a).then_some((a, 0.0, false))
            }
            _ => None,
        };
        let Some((from, to, fraction)) = place.filter(|_| needs_mix(stop.color, next.color)) else {
            continue;
        };
        let at = |t: f32| -> DefiniteLength {
            let p = from + (to - from) * t;
            if fraction {
                percentage(p).into()
            } else {
                px(p).into()
            }
        };
        // Polar spaces may turn the hue all the way around: never fewer
        // than four segments there.
        let min_depth =
            if method.hue.is_some() || matches!(method.space, MixSpace::Oklch | MixSpace::Hsl) {
                2
            } else {
                0
            };
        subdivide(
            method,
            stop.color,
            next.color,
            (0.0, stop.color),
            (1.0, next.color),
            0,
            min_depth,
            &mut |t, color| {
                out.push(ColorStop {
                    color,
                    position: Some(at(t)),
                });
            },
        );
    }
    out
}

/// Emits the samples of `a` to `b` in `method` between `lo` and `hi` (each
/// `(t, color)`), in order.
#[allow(clippy::too_many_arguments)]
fn subdivide(
    method: Interpolation,
    a: Color,
    b: Color,
    lo: (f32, Color),
    hi: (f32, Color),
    depth: u8,
    min_depth: u8,
    emit: &mut impl FnMut(f32, Color),
) {
    const MAX_DEPTH: u8 = 5;
    if depth >= MAX_DEPTH {
        return;
    }
    let t = (lo.0 + hi.0) / 2.0;
    let mid = method.mix(a, b, t);
    // Premultiplied, as a fully transparent end has no color to leave.
    let premultiplied = |c: Color| {
        let c = crate::color::Rgba::from(c);
        [c.r * c.a, c.g * c.a, c.b * c.a, c.a]
    };
    let (m, l, h) = (premultiplied(mid), premultiplied(lo.1), premultiplied(hi.1));
    let off = (0..4)
        .map(|i| (m[i] - (l[i] + h[i]) / 2.0).abs())
        .fold(0.0f32, f32::max);
    if depth >= min_depth && off * 255.0 <= 1.0 {
        return;
    }
    subdivide(method, a, b, lo, (t, mid), depth + 1, min_depth, emit);
    emit(t, mid);
    subdivide(method, a, b, (t, mid), hi, depth + 1, min_depth, emit);
}

/// Places unplaced stops as CSS does, when every placed one is a fraction
/// of the line: the first at 0, the last at 1, the others spread evenly
/// between their placed neighbors; then each at least the one before it.
fn spread_positions(stops: &mut [ColorStop]) {
    let fraction = |s: &ColorStop| match s.position {
        Some(DefiniteLength::Fraction(f)) => Some(f.0),
        _ => None,
    };
    if stops.is_empty()
        || stops
            .iter()
            .any(|s| s.position.is_some() && fraction(s).is_none())
    {
        return;
    }
    let n = stops.len();
    if stops[0].position.is_none() {
        stops[0].position = Some(percentage(0.0).into());
    }
    if stops[n - 1].position.is_none() {
        stops[n - 1].position = Some(percentage(1.0).into());
    }
    // CSS Images 4 §3.4.3 Step 2 clamps each stop to the largest preceding
    // stop, not 0%, so seed `max` from the first stop rather than 0.0.
    // The guard and Step 1 above guarantee `stops[0]` is a `Fraction`.
    let Some(mut max) = fraction(&stops[0]) else {
        return;
    };
    let mut i = 1;
    while i < n {
        let Some(p) = fraction(&stops[i]) else {
            // A run of unplaced stops up to the next placed one.
            let start = i - 1;
            let end = (i..n)
                .find(|&j| stops[j].position.is_some())
                .unwrap_or(n - 1);
            let (a, b) = (max, fraction(&stops[end]).unwrap_or(1.0).max(max));
            for (j, stop) in stops.iter_mut().enumerate().take(end).skip(i) {
                let t = (j - start) as f32 / (end - start) as f32;
                stop.position = Some(percentage(a + (b - a) * t).into());
            }
            i = end;
            continue;
        };
        max = max.max(p);
        stops[i].position = Some(percentage(max).into());
        i += 1;
    }
}

/// A stop's position: a percentage, or a length along a linear or radial
/// gradient's line (`10px`, `1rem`; resolved against the box when it is
/// drawn), or an angle around a conic one (`90deg`, `0.25turn`, as a
/// fraction of a turn).
fn stop_position(s: &str, conic: bool) -> Option<DefiniteLength> {
    let s = s.trim();
    if let Some(p) = s.strip_suffix('%') {
        return number(p).map(|p| percentage(p / 100.0).into());
    }
    if conic {
        angle(s).map(|a| percentage(a / 360.0).into())
    } else {
        // A zero length is the line's start whatever its length, as
        // before lengths were taken.
        length(s).map(|l| {
            if l == 0.0 {
                percentage(0.0).into()
            } else {
                px(l).into()
            }
        })
    }
}

/// Reads a gradient's geometry argument (without its interpolation
/// method) into `kind`; false when the argument is a color stop or invalid.
fn configure(kind: &mut GradientKind, arg: &str) -> bool {
    let w = words(arg);
    if w.is_empty() {
        return true;
    }
    match kind {
        GradientKind::Linear { .. } | GradientKind::LinearCorner { .. } => {
            if w[0] == "to" {
                let (mut h, mut v) = (0i8, 0i8);
                for &side in &w[1..] {
                    match side {
                        "top" if v == 0 => v = -1,
                        "bottom" if v == 0 => v = 1,
                        "left" if h == 0 => h = -1,
                        "right" if h == 0 => h = 1,
                        _ => return false,
                    }
                }
                *kind = match (h, v) {
                    (0, -1) => GradientKind::Linear { angle: deg(0.0) },
                    (1, 0) => GradientKind::Linear { angle: deg(90.0) },
                    (0, 1) => GradientKind::Linear { angle: deg(180.0) },
                    (-1, 0) => GradientKind::Linear { angle: deg(270.0) },
                    (0, 0) => return false,
                    // A corner: the angle depends on the box's shape.
                    (h, v) => GradientKind::LinearCorner {
                        right: h > 0,
                        bottom: v > 0,
                    },
                };
                true
            } else if w.len() == 1
                && let Some(a) = angle(w[0])
            {
                *kind = GradientKind::Linear { angle: deg(a) };
                true
            } else {
                false
            }
        }
        GradientKind::Radial { circle, size, x, y } => {
            let (mut next_circle, mut next_size, mut next_pos) = (None, None, None);
            for (i, &word) in w.iter().enumerate() {
                match word {
                    "circle" if next_circle.is_none() => next_circle = Some(true),
                    "ellipse" if next_circle.is_none() => next_circle = Some(false),
                    "closest-side" if next_size.is_none() => {
                        next_size = Some(GradientSize::ClosestSide);
                    }
                    "closest-corner" if next_size.is_none() => {
                        next_size = Some(GradientSize::ClosestCorner);
                    }
                    "farthest-side" if next_size.is_none() => {
                        next_size = Some(GradientSize::FarthestSide);
                    }
                    "farthest-corner" if next_size.is_none() => {
                        next_size = Some(GradientSize::FarthestCorner);
                    }
                    "at" => {
                        let Some(pos) = position(&w[i + 1..]) else {
                            return false;
                        };
                        next_pos = Some(pos);
                        break;
                    }
                    _ => return false,
                }
            }
            if let Some(c) = next_circle {
                *circle = c;
            }
            if let Some(s) = next_size {
                *size = s;
            }
            if let Some((px, py)) = next_pos {
                (*x, *y) = (Percentage(px), Percentage(py));
            }
            true
        }
        GradientKind::Conic { from, x, y } => {
            let mut rest = w.as_slice();
            let next_from = if let ["from", a, tail @ ..] = rest {
                let Some(a) = angle(a) else {
                    return false;
                };
                rest = tail;
                Some(deg(a))
            } else {
                None
            };
            let next_pos = match rest {
                [] => None,
                ["at", tail @ ..] => {
                    let Some(pos) = position(tail) else {
                        return false;
                    };
                    Some(pos)
                }
                _ => return false,
            };
            if let Some(f) = next_from {
                *from = f;
            }
            if let Some((px, py)) = next_pos {
                (*x, *y) = (Percentage(px), Percentage(py));
            }
            true
        }
    }
}

/// A position (`center`, `top left`, `25% 75%`) as fractions of the box.
pub(crate) fn position(w: &[&str]) -> Option<(f32, f32)> {
    let h = |s: &str| match s {
        "left" => Some(0.0),
        "center" => Some(0.5),
        "right" => Some(1.0),
        p => amount(p),
    };
    let v = |s: &str| match s {
        "top" => Some(0.0),
        "center" => Some(0.5),
        "bottom" => Some(1.0),
        p => amount(p),
    };
    match *w {
        [a @ ("top" | "bottom")] => Some((0.5, v(a)?)),
        [a] => Some((h(a)?, 0.5)),
        [
            a @ ("top" | "bottom" | "center"),
            b @ ("left" | "right" | "center"),
        ] => Some((h(b)?, v(a)?)),
        [a, b] => Some((h(a)?, v(b)?)),
        _ => None,
    }
}

/// A `clip-path` shape (CSS Shapes'): `inset()` or `polygon()`.
pub(crate) fn clip_path(s: &str) -> Option<ClipPath> {
    let s = s.trim();
    let args = |name: &str| s.strip_prefix(name)?.strip_suffix(')');
    if let Some(args) = args("inset(") {
        return clip_inset(args).map(ClipPath::Inset);
    }
    clip_polygon(args("polygon(")?)
}

/// `inset()`'s arguments: one to four lengths or percentages for the edges,
/// as `margin` takes them, then optionally `round` and one to four radii, as
/// `border-radius` takes them (in points: no percentages, no `/` for
/// elliptical corners).
fn clip_inset(args: &str) -> Option<ClipInset> {
    let words = words(args);
    let round = words.iter().position(|w| *w == "round");
    let (edges, radii) = match round {
        Some(i) => (&words[..i], Some(&words[i + 1..])),
        None => (&words[..], None),
    };
    let edges = edges
        .iter()
        .map(|w| linear_length(w))
        .collect::<Option<Vec<_>>>()?;
    let edges = crate::geometry::Edges::from(sides(&edges)?);
    let mut clip = ClipInset::new();
    clip.offsets = edges.map(|e| e.0);
    clip.fractions = edges.map(|e| e.1);
    if let Some(radii) = radii {
        let radii = radii
            .iter()
            .map(|w| length(w).filter(|r| *r >= 0.0).map(px))
            .collect::<Option<Vec<_>>>()?;
        // `border-radius` spreads its values over the corners from the top
        // left as the box shorthands do over the edges from the top.
        let [top_left, top_right, bottom_right, bottom_left] = sides(&radii)?;
        clip = clip.corner_radii(crate::geometry::Corners {
            top_left,
            top_right,
            bottom_right,
            bottom_left,
        });
    }
    Some(clip)
}

/// `polygon()`'s arguments: optionally a fill rule, then the points, each
/// two lengths or percentages.
fn clip_polygon(args: &str) -> Option<ClipPath> {
    let mut parts = split_top(args, ',');
    let fill_rule = match parts[0] {
        "nonzero" => Some(FillRule::NonZero),
        "evenodd" => Some(FillRule::EvenOdd),
        _ => None,
    };
    if fill_rule.is_some() {
        parts.remove(0);
    }
    if parts.is_empty() {
        return None;
    }
    let points = parts
        .into_iter()
        .map(|part| match *words(part) {
            [x, y] => {
                let (x, y) = (linear_length(x)?, linear_length(y)?);
                Some((point(x.1, y.1), point(x.0, y.0)))
            }
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    Some(ClipPath::Polygon {
        fill_rule: fill_rule.unwrap_or_default(),
        points: points.into(),
    })
}

/// A length or a percentage, or a `calc()` that adds the two up: the length
/// and the fraction it comes to.
fn linear_length(s: &str) -> Option<(Points, Percentage)> {
    if s.starts_with("calc(") {
        let mut calc = Calc { rest: s, depth: 0 };
        return match calc.value()? {
            CalcValue::Length(length, fraction)
                if calc.rest.is_empty() && length.is_finite() && fraction.is_finite() =>
            {
                Some((px(length), percentage(fraction)))
            }
            _ => None,
        };
    }
    match length_or_percent(s)? {
        DefiniteLength::Absolute(l) => Some((l.to_points(REM_SIZE), percentage(0.0))),
        DefiniteLength::Fraction(f) => Some((Points::ZERO, f)),
    }
}

/// What a part of a `calc()` comes to.
#[derive(Clone, Copy)]
enum CalcValue {
    Number(f32),
    /// Points, and a fraction of what percentages are of.
    Length(f32, f32),
}

/// Reads a `calc()` of lengths and percentages, as CSS does: `+` and `-` have
/// whitespace around them and take two of a kind, `*` and `/` need a number.
struct Calc<'a> {
    rest: &'a str,
    /// The parentheses open.
    depth: usize,
}

impl Calc<'_> {
    const MAX_DEPTH: usize = 32;

    fn sum(&mut self) -> Option<CalcValue> {
        use CalcValue::{Length, Number};
        let mut sum = self.product()?;
        loop {
            let at = self.rest.trim_start();
            let sign = match at.as_bytes().first() {
                Some(b'+') => 1.0,
                Some(b'-') => -1.0,
                _ => return Some(sum),
            };
            let after = &at[1..];
            if at.len() == self.rest.len() || !after.starts_with(char::is_whitespace) {
                return None;
            }
            self.rest = after;
            sum = match (sum, self.product()?) {
                (Number(a), Number(b)) => Number(a + sign * b),
                (Length(a, b), Length(c, d)) => Length(a + sign * c, b + sign * d),
                _ => return None,
            };
        }
    }

    fn product(&mut self) -> Option<CalcValue> {
        use CalcValue::{Length, Number};
        let mut product = self.value()?;
        loop {
            let at = self.rest.trim_start();
            let divides = match at.as_bytes().first() {
                Some(b'*') => false,
                Some(b'/') => true,
                _ => return Some(product),
            };
            self.rest = &at[1..];
            product = match (product, self.value()?) {
                (_, Number(0.0)) if divides => return None,
                (Number(a), Number(b)) if divides => Number(a / b),
                (Length(a, b), Number(n)) if divides => Length(a / n, b / n),
                _ if divides => return None,
                (Number(a), Number(b)) => Number(a * b),
                (Length(a, b), Number(n)) | (Number(n), Length(a, b)) => Length(a * n, b * n),
                (Length(..), Length(..)) => return None,
            };
        }
    }

    fn value(&mut self) -> Option<CalcValue> {
        let at = self.rest.trim_start();
        if let Some(inner) = at.strip_prefix("calc(").or_else(|| at.strip_prefix('(')) {
            if self.depth == Self::MAX_DEPTH {
                return None;
            }
            self.depth += 1;
            self.rest = inner;
            let sum = self.sum()?;
            self.rest = self.rest.trim_start().strip_prefix(')')?;
            self.depth -= 1;
            return Some(sum);
        }
        let end = at
            .find(|c: char| c.is_whitespace() || matches!(c, '*' | '/' | '(' | ')'))
            .unwrap_or(at.len());
        let (word, rest) = at.split_at(end);
        self.rest = rest;
        if let Some(n) = number(word) {
            return Some(CalcValue::Number(n));
        }
        let (length, fraction) = linear_length(word)?;
        Some(CalcValue::Length(length.0, fraction.0))
    }
}

/// One to four values as CSS's box shorthands spread them: top, right,
/// bottom, left.
fn sides<T: Copy>(v: &[T]) -> Option<[T; 4]> {
    Some(match *v {
        [a] => [a, a, a, a],
        [a, b] => [a, b, a, b],
        [a, b, c] => [a, b, c, b],
        [a, b, c, d] => [a, b, c, d],
        _ => return None,
    })
}

/// An `object-position` (CSS's `<position>`): one value (`top`, `25%`,
/// the other axis centered), two (`left bottom`, `bottom left`, `25% 10px`,
/// `right 30%`: horizontal first unless both are keywords) or four, edges
/// with offsets (`right 10px bottom 20%`, either axis first). Three values
/// are not a `<position>`, as in browsers.
pub(crate) fn object_position(s: &str) -> Option<ObjectPosition> {
    use crate::style::PositionAxis as A;
    #[derive(Clone, Copy, PartialEq)]
    enum Word {
        Left,
        Right,
        Top,
        Bottom,
        Center,
        Length(DefiniteLength),
    }
    let word = |w: &str| -> Option<Word> {
        Some(match w {
            "left" => Word::Left,
            "right" => Word::Right,
            "top" => Word::Top,
            "bottom" => Word::Bottom,
            "center" => Word::Center,
            w => Word::Length(length_or_percent(w)?),
        })
    };
    let horizontal = |w: Word| -> Option<A> {
        match w {
            Word::Left => Some(A::START),
            Word::Center => Some(A::CENTER),
            Word::Right => Some(A::END),
            Word::Length(l) => Some(A::start(l)),
            _ => None,
        }
    };
    let vertical = |w: Word| -> Option<A> {
        match w {
            Word::Top => Some(A::START),
            Word::Center => Some(A::CENTER),
            Word::Bottom => Some(A::END),
            Word::Length(l) => Some(A::start(l)),
            _ => None,
        }
    };
    let words: Vec<&str> = s.split_whitespace().collect();
    let (x, y) = match words.as_slice() {
        [a] => match word(a)? {
            w @ (Word::Top | Word::Bottom) => (A::CENTER, vertical(w)?),
            w => (horizontal(w)?, A::CENTER),
        },
        [a, b] => {
            let (a, b) = (word(a)?, word(b)?);
            // Two keywords go in either order (`top left`).
            let keyword = |w: Word| !matches!(w, Word::Length(_));
            let swapped = keyword(a)
                && keyword(b)
                && (matches!(a, Word::Top | Word::Bottom) || matches!(b, Word::Left | Word::Right));
            let (a, b) = if swapped { (b, a) } else { (a, b) };
            (horizontal(a)?, vertical(b)?)
        }
        [e1, o1, e2, o2] => {
            let mut x = None;
            let mut y = None;
            for (edge, o) in [(*e1, *o1), (*e2, *o2)] {
                let o = length_or_percent(o)?;
                let (slot, axis) = match edge {
                    "left" => (&mut x, A::start(o)),
                    "right" => (&mut x, A::end(o)),
                    "top" => (&mut y, A::start(o)),
                    "bottom" => (&mut y, A::end(o)),
                    _ => return None,
                };
                if slot.replace(axis).is_some() {
                    return None;
                }
            }
            (x?, y?)
        }
        _ => return None,
    };
    Some(ObjectPosition::new(x, y))
}

/// A `filter` list (`none` is empty).
pub(crate) fn filters(s: &str) -> Option<Vec<Filter>> {
    Some(filter_list(s)?.into_iter().map(|(f, _)| f).collect())
}

/// A `filter` list, each function with whether it names its color: a
/// `drop-shadow()` without one is black here, CSS's `currentColor` for a
/// style to fill in.
pub(crate) fn filter_list(s: &str) -> Option<Vec<(Filter, bool)>> {
    let s = s.trim();
    if s.is_empty() || s == "none" {
        return Some(Vec::new());
    }
    words(s).into_iter().map(filter).collect()
}

fn filter(s: &str) -> Option<(Filter, bool)> {
    let open = s.find('(')?;
    let name = &s[..open];
    let arg = s[open + 1..].strip_suffix(')')?.trim();
    let factor = |default: f32| {
        if arg.is_empty() {
            Some(default)
        } else {
            // CSS Filter Effects 1 §5 forbids negative filter amounts.
            amount(arg).filter(|n| n.is_finite() && *n >= 0.0)
        }
    };
    let mut named = true;
    let filter = match name {
        "blur" => Filter::Blur(px(if arg.is_empty() {
            0.0
        } else {
            length(arg).filter(|n| n.is_finite() && *n >= 0.0)?
        })),
        "brightness" => Filter::Brightness(factor(1.0)?),
        "contrast" => Filter::Contrast(factor(1.0)?),
        "grayscale" => Filter::Grayscale(factor(1.0)?.min(1.0)),
        "hue-rotate" => Filter::HueRotate(deg(if arg.is_empty() { 0.0 } else { angle(arg)? })),
        "invert" => Filter::Invert(factor(1.0)?.min(1.0)),
        "opacity" => Filter::Opacity(factor(1.0)?.min(1.0)),
        "saturate" => Filter::Saturate(factor(1.0)?),
        "sepia" => Filter::Sepia(factor(1.0)?.min(1.0)),
        "drop-shadow" => {
            let (s, colored) = shadow_layer(arg, false)?;
            named = colored;
            Filter::DropShadow {
                offset_x: s.offset_x,
                offset_y: s.offset_y,
                blur: s.blur,
                color: s.color,
            }
        }
        _ => return None,
    };
    Some((filter, named))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_color_in_values() {
        assert!(mentions_current_color(
            "color-mix(in srgb, CurrentColor 50%, red)"
        ));
        // Part of a longer name: not the keyword.
        assert!(!mentions_current_color("var(--currentcolor) currentcolors"));
        assert_eq!(
            with_current_color("0 1px currentColor, 0 2px currentcolor", Color(0x1234_56ff)),
            "0 1px #123456ff, 0 2px #123456ff"
        );
    }

    #[test]
    fn object_positions() {
        use crate::style::PositionAxis as A;
        let p = |s: &str| object_position(s).unwrap_or_else(|| panic!("{s}"));
        let l = |v: f32| DefiniteLength::from(px(v));
        let f = |v: f32| DefiniteLength::from(percentage(v));
        let at = ObjectPosition::new;
        assert_eq!(p("center"), ObjectPosition::CENTER);
        assert_eq!(p("top"), at(A::CENTER, A::START));
        assert_eq!(p("bottom"), at(A::CENTER, A::END));
        assert_eq!(p("left"), at(A::START, A::CENTER));
        assert_eq!(p("25%"), at(A::start(f(0.25)), A::CENTER));
        assert_eq!(p("left top"), at(A::START, A::START));
        assert_eq!(p("top left"), at(A::START, A::START));
        assert_eq!(p("bottom right"), at(A::END, A::END));
        assert_eq!(p("center top"), at(A::CENTER, A::START));
        assert_eq!(p("top center"), at(A::CENTER, A::START));
        assert_eq!(p("25% 75%"), at(A::start(f(0.25)), A::start(f(0.75))));
        assert_eq!(p("10px 1rem"), at(A::start(l(10.0)), A::start(l(16.0))));
        assert_eq!(p("right 30%"), at(A::END, A::start(f(0.3))));
        assert_eq!(
            p("right 10px bottom 20%"),
            at(A::end(l(10.0)), A::end(f(0.2)))
        );
        assert_eq!(
            p("bottom 20% right 10px"),
            at(A::end(l(10.0)), A::end(f(0.2)))
        );
        // Not `<position>`s, as in browsers.
        for bad in [
            "",
            "middle",
            "left right",
            "top bottom",
            "10px left",
            "top 10px",
            "left 10px top",
            "center 10px top 5px",
            "left 10px left 5px",
            "1 2 3 4 5",
        ] {
            assert!(object_position(bad).is_none(), "{bad}");
        }
        // Written back as CSS, it reads the same.
        for s in ["top left", "25% 75%", "right 10px bottom 20%", "center"] {
            let v = p(s);
            assert_eq!(p(&v.to_string()), v, "{s}");
        }
    }

    #[test]
    fn object_positions_place_content() {
        use crate::geometry::{point, size};
        let at = |s: &str| {
            // A 100x300 image covering a 100x100 box.
            object_position(s)
                .unwrap()
                .place(size(px(100.0), px(100.0)), size(px(100.0), px(300.0)))
        };
        assert_eq!(at("center"), point(px(0.0), px(-100.0)));
        assert_eq!(at("top"), point(px(0.0), px(0.0)));
        assert_eq!(at("bottom"), point(px(0.0), px(-200.0)));
        assert_eq!(at("left 10px top 25%"), point(px(10.0), px(-50.0)));
        assert_eq!(at("right 10px bottom 10px"), point(px(-10.0), px(-210.0)));
    }

    /// The packed values CSS colors had before the Rust API took `Hsla`
    /// (`crate::color`): TSX apps render as they did.
    #[test]
    fn css_colors_keep_their_packed_values() {
        for (css, packed) in [
            ("#fff", 0xffffffff),
            ("#0000", 0x00000000),
            ("#1a2b3c", 0x1a2b3cff),
            ("#1a2b3c80", 0x1a2b3c80),
            ("rgb(255, 0, 10)", 0xff000aff),
            ("rgb(0 0 0 / 0.1)", 0x0000001a),
            ("rgba(0,0,0,0.5)", 0x00000080),
            ("rgb(50% 25% 12.5%)", 0x804020ff),
            ("rgb(12.7 200.4 99.5)", 0x0dc864ff),
            ("hsl(0 100% 50%)", 0xff0000ff),
            ("hsl(120, 100%, 25%)", 0x008000ff),
            ("hsl(240 100% 50%)", 0x0000ffff),
            ("hsl(200 50% 50%)", 0x4095bfff),
            ("hsl(30 80% 60% / 0.4)", 0xeb994766),
            ("hsl(-30 80% 60%)", 0xeb4799ff),
            ("hsl(390 80% 60%)", 0xeb9947ff),
            ("hsl(0.5turn 33% 77%)", 0xb1d8d8ff),
            ("hsl(1rad 20% 30%)", 0x5c5a3dff),
            ("hsla(210, 40%, 96%, 0.85)", 0xf1f5f9d9),
            ("hsl(359.9 100% 50%)", 0xff0000ff),
            ("hsl(17 3% 97%)", 0xf8f7f7ff),
            ("hsl(222.2 84% 4.9%)", 0x020817ff),
            ("hsl(217.2 91.2% 59.8%)", 0x3b82f6ff),
            ("hsl(0 0% 50%)", 0x808080ff),
            ("hsl(60 100% 100%)", 0xffffffff),
            ("hsl(300 76% 72%)", 0xee81eeff),
            ("hsl(45deg 93% 47%)", 0xe7b008ff),
            ("hsl(160 84% 39% / 50%)", 0x10b77f80),
            ("oklch(62.3% 0.214 259.815)", 0x2b7fffff),
            ("oklab(1 0 0)", 0xffffffff),
            ("oklch(0.7 0.1 30 / 0.5)", 0xd5867980),
            ("RebeccaPurple", 0x663399ff),
            ("transparent", 0x00000000),
            ("teal", 0x008080ff),
        ] {
            assert_eq!(color(css), Some(Color(packed)), "{css}");
            // And through the Rust API's colors.
            let hsla: crate::Hsla = css.parse().unwrap();
            assert_eq!(Color::from(hsla), Color(packed), "{css}");
        }
    }

    #[test]
    fn colors() {
        assert_eq!(color("#fff"), Some(Color(0xffff_ffff)));
        assert_eq!(color("rgb(255, 0, 10)"), Some(Color(0xff00_0aff)));
        assert_eq!(color("rgb(0 0 0 / 0.1)"), Some(Color(0x0000_001a)));
        assert_eq!(color("rgba(0,0,0,0.5)"), Some(Color(0x0000_0080)));
        assert_eq!(color("hsl(0 100% 50%)"), Some(Color(0xff00_00ff)));
        assert_eq!(color("hsl(120, 100%, 25%)"), Some(Color(0x0080_00ff)));
        assert_eq!(color("RebeccaPurple"), Some(Color(0x6633_99ff)));
        assert_eq!(color("transparent"), Some(Color::TRANSPARENT));
        // Tailwind's blue-500.
        assert_eq!(
            color("oklch(62.3% 0.214 259.815)"),
            Some(Color(0x2b7f_ffff))
        );
        assert_eq!(color("oklab(1 0 0)"), Some(Color(0xffff_ffff)));
        assert_eq!(color("nope"), None);
    }

    #[test]
    fn oklch_rejects_an_invalid_hue() {
        for bad in [
            "oklch(0.7 0.1 banana)",
            "oklch(0.7 0.1 30foo)",
            "oklch(0.7 0.1 45%)",
        ] {
            assert_eq!(color(bad), None, "{bad}");
        }
        assert!(color("oklch(0.7 0.1 0.5turn)").is_some());
        assert_eq!(color("oklch(0.7 0.1 none)"), color("oklch(0.7 0.1 0)"));
        assert_eq!(color("oklch(0.7 0.1 NONE)"), color("oklch(0.7 0.1 0)"));
        assert!(color("oklch(0.7 0.1 none)").is_some());
    }

    /// CSS Color 4 §9.2–9.3: lightness `L` clamps to `[0, 1]` (`0%..=100%`)
    /// in both `oklab()` and `oklch()`, and chroma `C` in `oklch()` clamps
    /// negative values to `0` without capping positive chroma above `0.4`.
    #[test]
    fn oklab_and_oklch_clamp_lightness_and_negative_chroma() {
        // Negative chroma in oklch() must clamp to 0 (achromatic grey), not
        // flip to the complementary hue 180deg away.
        let grey = color("oklch(0.7 0 30)").unwrap();
        assert_eq!(color("oklch(0.7 -0.2 30)"), Some(grey));
        assert_eq!(color("oklch(0.7 -50% 30)"), Some(grey));
        assert_ne!(color("oklch(0.7 -0.2 30)"), color("oklch(0.7 0.2 210)"));

        // Positive chroma in oklch() is unbounded above 0.4 / 100%.
        assert_eq!(color("oklch(0.7 125% 150)"), color("oklch(0.7 0.5 150)"));
        assert_ne!(color("oklch(0.7 0.5 150)"), color("oklch(0.7 0.4 150)"));

        // Lightness > 1 / 100% clamps to 1 in both oklab() and oklch().
        assert_eq!(color("oklab(2 0 0.4)"), color("oklab(1 0 0.4)"));
        assert_eq!(color("oklab(150% 0 0.4)"), color("oklab(100% 0 0.4)"));
        assert_eq!(color("oklch(1.5 0.3 90)"), color("oklch(1 0.3 90)"));
        assert_eq!(color("oklch(200% 0.3 90)"), color("oklch(100% 0.3 90)"));

        // Lightness < 0 / 0% clamps to 0 in both oklab() and oklch().
        assert_eq!(color("oklab(-0.5 0 0.4)"), color("oklab(0 0 0.4)"));
        assert_eq!(color("oklab(-20% 0 0.4)"), color("oklab(0% 0 0.4)"));
        assert_eq!(color("oklch(-0.5 0.3 90)"), color("oklch(0 0.3 90)"));
        assert_eq!(color("oklch(-50% 0.3 90)"), color("oklch(0% 0.3 90)"));

        // Negative a/b axes in oklab() stay signed (blue-green quadrant).
        assert_ne!(color("oklab(0.6 -0.15 -0.1)"), color("oklab(0.6 0 0)"));
    }

    /// CSS Color 4: `none` is a missing component, read as 0, in the
    /// space-separated syntax of every color function and its alpha; the
    /// comma-separated legacy syntax does not take it.
    #[test]
    fn none_is_a_missing_component() {
        for (with_none, zero) in [
            ("rgb(none 128 255)", "rgb(0 128 255)"),
            ("rgb(255 0 0 / none)", "rgb(255 0 0 / 0)"),
            ("hsl(none 100% 50%)", "hsl(0 100% 50%)"),
            ("hsl(120 none 50%)", "hsl(120 0% 50%)"),
            ("hsl(120 100% 50% / NONE)", "hsl(120 100% 50% / 0)"),
            ("oklab(none 0.1 0.1)", "oklab(0 0.1 0.1)"),
            ("oklch(0.7 none 30)", "oklch(0.7 0 30)"),
            ("oklch(0.7 0.1 30 / none)", "oklch(0.7 0.1 30 / 0)"),
        ] {
            assert!(color(with_none).is_some(), "{with_none}");
            assert_eq!(color(with_none), color(zero), "{with_none}");
        }
        for legacy in [
            "rgb(none, 0, 0)",
            "rgba(255, 0, 0, none)",
            "hsl(none, 100%, 50%)",
        ] {
            assert_eq!(color(legacy), None, "{legacy}");
        }
    }

    /// Whether two packed colors differ by at most one step per channel:
    /// mixes of polar colors go through 8-bit inputs and `f32` math.
    fn near(a: Option<Color>, b: Option<Color>) -> bool {
        let (Some(Color(a)), Some(Color(b))) = (a, b) else {
            return false;
        };
        (0..4).all(|i| ((a >> (i * 8)) & 0xff).abs_diff((b >> (i * 8)) & 0xff) <= 1)
    }

    /// `color-mix()`, against what CSS Color 5 and browsers compute.
    #[test]
    fn color_mix() {
        for (css, packed) in [
            // Both percentages omitted: 50 / 50.
            ("color-mix(in srgb, red, blue)", 0x800080ff),
            ("COLOR-MIX(IN SRGB, red, blue)", 0x800080ff),
            // One omitted: the rest of 100%, before or after the color.
            ("color-mix(in srgb, red 25%, blue)", 0x4000bfff),
            ("color-mix(in srgb, 25% red, blue)", 0x4000bfff),
            ("color-mix(in srgb, red, blue 75%)", 0x4000bfff),
            ("color-mix(in srgb, red 100%, blue)", 0xff0000ff),
            // A sum below 100%: scaled, and the result's alpha times the sum.
            ("color-mix(in srgb, red 20%, blue 30%)", 0x66009980),
            // A sum above 100%: scaled, alpha kept.
            ("color-mix(in srgb, red 75%, blue 75%)", 0x800080ff),
            // Premultiplied alpha: transparent only lowers the alpha.
            ("color-mix(in srgb, #ff0000 30%, transparent)", 0xff00004d),
            ("color-mix(in oklab, transparent, #3b82f6)", 0x3b82f680),
            ("color-mix(in oklch, transparent, #3b82f6 40%)", 0x3b82f666),
            (
                "color-mix(in srgb, rgb(255 0 0 / 0.5), rgb(0 0 255))",
                0x5500aabf,
            ),
            ("color-mix(in srgb-linear, red, blue)", 0xbc00bcff),
            ("color-mix(in xyz, red, blue)", 0xbc00bcff),
            ("color-mix(in oklab, white, black)", 0x636363ff),
            // HSL hues: shorter and longer ways around.
            (
                "color-mix(in hsl, hsl(350 100% 50%), hsl(30 100% 50%))",
                0xff2b00ff,
            ),
            (
                "color-mix(in hsl longer hue, hsl(350 100% 50%), hsl(30 100% 50%))",
                0x00d5ffff,
            ),
            // Nested.
            (
                "color-mix(in srgb, color-mix(in srgb, red, blue), black)",
                0x400040ff,
            ),
        ] {
            assert!(
                near(color(css), Some(Color(packed))),
                "{css}: {:x?}",
                color(css)
            );
        }
        // OKLCh hue interpolation, against the colors it should land on.
        let a = "oklch(0.7 0.1 350)";
        let b = "oklch(0.7 0.1 30)";
        for (method, expected) in [
            ("", "oklch(0.7 0.1 10)"),
            (" shorter hue", "oklch(0.7 0.1 10)"),
            (" longer hue", "oklch(0.7 0.1 190)"),
            (" increasing hue", "oklch(0.7 0.1 10)"),
            (" decreasing hue", "oklch(0.7 0.1 190)"),
        ] {
            let css = format!("color-mix(in oklch{method}, {a}, {b})");
            assert!(
                near(color(&css), color(expected)),
                "{css}: {:x?}",
                color(&css)
            );
        }
        // A grey's hue is powerless: the mix keeps the other color's.
        assert!(near(
            color("color-mix(in oklch, white, oklch(0.7 0.1 30))"),
            color("oklch(0.85 0.05 30)")
        ));
        assert!(near(
            color("color-mix(in hsl, white, hsl(120 100% 50%))"),
            color("hsl(120 50% 75%)")
        ));
        for css in [
            "color-mix(in srgb, red 0%, blue 0%)",
            "color-mix(in srgb, red -10%, blue)",
            "color-mix(in srgb, red 120%, blue)",
            "color-mix(in srgb, red 10% 20%, blue)",
            "color-mix(in srgb, red 10, blue)",
            "color-mix(srgb, red, blue)",
            "color-mix(in nope, red, blue)",
            "color-mix(in srgb shorter hue, red, blue)",
            "color-mix(in oklch sideways hue, red, blue)",
            "color-mix(in oklch shorter, red, blue)",
            "color-mix(in srgb, red)",
            "color-mix(in srgb, red, blue, green)",
            "color-mix(in srgb, red, nope)",
        ] {
            assert_eq!(color(css), None, "{css}");
        }
    }

    /// Color functions nested past [`MAX_EXPR_DEPTH`] are no color,
    /// whichever color of a mix they are, instead of overflowing the stack.
    #[test]
    fn color_mix_nesting_is_limited() {
        let nest = |open: &str, leaf: &str, close: &str, mixes: usize| {
            format!("{}{leaf}{}", open.repeat(mixes), close.repeat(mixes))
        };
        // A small stack, as threads other than the main one may have.
        let check = move || {
            for (open, close) in [
                ("color-mix(in srgb, ", ", red)"),
                ("color-mix(in srgb, ", " 40%, red)"),
                ("color-mix(in srgb, red, ", ")"),
                ("color-mix(in srgb, red, 40% ", ")"),
                // Unmatched closing ones hide the nesting from a count of
                // the parentheses.
                ("color-mix(in srgb, red, ))", ")"),
                ("color-mix(in srgb, red, ]]", ")"),
                ("color-mix(in srgb, red, ])", ")"),
                ("color-mix(in srgb, red, )))", ")"),
            ] {
                let max = MAX_EXPR_DEPTH;
                assert_eq!(color(&nest(open, "red", close, max)), color("red"));
                assert_eq!(color(&nest(open, "red", close, max + 1)), None);
                // The innermost function counts too.
                let leaf = "rgb(255 0 0)";
                assert_eq!(color(&nest(open, leaf, close, max - 1)), color("red"));
                assert_eq!(color(&nest(open, leaf, close, max)), None);

                assert_eq!(color(&nest(open, "red", close, 10_000)), None);
            }
            let deep = nest("color-mix(in srgb, ", "red", ", red)", 10_000);
            assert_eq!(box_shadows(&format!("0 1px 2px {deep}")), None);
            assert_eq!(gradient(&format!("linear-gradient({deep}, blue)")), None);
        };
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(check)
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn shadows() {
        let s = box_shadows("0 1px 3px 0 rgb(0 0 0 / 0.1), inset 0 1px 2px -1px #f00").unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!(
            (s[0].offset_y, s[0].blur, s[0].spread),
            (px(1.0), px(3.0), px(0.0))
        );
        assert_eq!(s[0].color, Color(0x0000_001a));
        assert!(s[1].inset);
        assert_eq!(s[1].spread, px(-1.0));
        assert_eq!(s[1].color, Color(0xff00_00ff));
        assert!(box_shadows("none").unwrap().is_empty());
        assert!(box_shadows("1px").is_none());
    }

    /// `cargo test --release -p nsh-core bench_gradient_oklab -- --ignored
    /// --nocapture`: the stops a Tailwind gradient gets, sampled in Oklab,
    /// which its node's styling pays each time its classes apply.
    #[test]
    #[ignore]
    fn bench_gradient_oklab() {
        use crate::geometry::percentage;
        let stops = |c: [u32; 3]| {
            [0.0, 0.4, 1.0]
                .iter()
                .zip(c)
                .map(|(&p, c)| ColorStop {
                    color: Color(c),
                    position: Some(percentage(p).into()),
                })
                .collect::<Vec<_>>()
        };
        for c in [
            [0x2b7f_ffff, 0xad46_ffff, 0xf633_9aff],
            [0xff00_00ff, 0x00ff_00ff, 0x0000_ffff],
            [0x1818_1bff, 0x2727_2aff, 0],
        ] {
            let n = interpolate_stops(stops(c), Interpolation::OKLAB).len();
            let t = std::time::Instant::now();
            for _ in 0..1000 {
                std::hint::black_box(interpolate_stops(stops(c), Interpolation::OKLAB));
            }
            println!("{c:08x?}: {n} stops, {:?} per gradient", t.elapsed() / 1000);
        }
    }

    #[test]
    fn gradient_syntax() {
        let g = gradient("linear-gradient(to right, #f00, rgb(0 0 255) 80%)").unwrap();
        assert_eq!(g.kind, GradientKind::Linear { angle: deg(90.0) });
        assert_eq!(g.stops[1].position, Some(percentage(0.8).into()));
        let g = gradient("linear-gradient(45deg in oklab, red, blue)").unwrap();
        assert_eq!(g.kind, GradientKind::Linear { angle: deg(45.0) });
        // `in oklab` mixes in Oklab: stops sampled there are placed between
        // the two, the halfway one CSS's `color-mix(in oklab, red, blue)`.
        assert!(g.stops.len() > 2);
        let half = g
            .stops
            .iter()
            .find(|s| s.position == Some(percentage(0.5).into()))
            .unwrap();
        assert_eq!(half.color, color("color-mix(in oklab, red, blue)").unwrap());
        // In sRGB (or saying nothing, legacy colors), the platforms' own.
        for g in [
            "linear-gradient(in srgb, red, blue)",
            "linear-gradient(red, blue)",
            "linear-gradient(#f00, rgb(0 0 255), hsl(120 100% 50%))",
            "linear-gradient(in srgb, oklch(60% 0.2 30), blue)",
        ] {
            assert!(gradient(g).unwrap().stops.len() <= 3, "{g}");
        }
        // Saying nothing with a modern color, Oklab (CSS Color 4).
        assert!(
            gradient("linear-gradient(oklch(60% 0.2 30), blue)")
                .unwrap()
                .stops
                .len()
                > 2
        );
        let g = gradient("linear-gradient(to right in oklch longer hue, red, blue)").unwrap();
        assert_eq!(g.kind, GradientKind::Linear { angle: deg(90.0) });
        assert!(g.stops.len() >= 5);
        // The method before the direction, and in any case.
        for g in [
            "linear-gradient(in oklch longer hue to right, red, blue)",
            "linear-gradient(IN OKLCH LONGER HUE to right, red, blue)",
        ] {
            let g = gradient(g).unwrap();
            assert_eq!(g.kind, GradientKind::Linear { angle: deg(90.0) }, "{g:?}");
            assert!(g.stops.len() >= 5);
        }
        let g = gradient("radial-gradient(in oklab circle at 25% 75%, red, blue)").unwrap();
        assert!(matches!(g.kind, GradientKind::Radial { circle: true, .. }));
        assert!(g.stops.len() > 2);
        let g = gradient("linear-gradient(in hsl, red 0 10px, blue 30px)").unwrap();
        assert_eq!(g.stops[1].position, Some(px(10.0).into()));
        assert!(g.stops.len() > 3);
        assert_eq!(g.stops.last().unwrap().position, Some(px(30.0).into()));
        // A space NSH does not mix in is no gradient (a browser's is).
        assert!(gradient("linear-gradient(in display-p3, red, blue)").is_none());
        // A stop holding `in` inside a function is a stop.
        assert!(gradient("linear-gradient(color-mix( in srgb, red, blue), blue)").is_some());
        let g = gradient("radial-gradient(circle at 25% 75%, red, blue)").unwrap();
        assert_eq!(
            g.kind,
            GradientKind::Radial {
                circle: true,
                size: GradientSize::FarthestCorner,
                x: percentage(0.25),
                y: percentage(0.75)
            }
        );
        let g = gradient("conic-gradient(from 90deg, red, blue, red)").unwrap();
        assert_eq!(g.stops.len(), 3);
        assert!(gradient("linear-gradient(red)").unwrap().stops.len() == 2);
    }

    #[test]
    fn longer_hue_gradient_with_equal_stops_sweeps_full_circle() {
        // Equal chromatic stops with `longer hue` sweep 360° around the hue
        // wheel, passing through the opposite hue at the midpoint.
        let hsl = gradient("linear-gradient(in hsl longer hue, red, red)").unwrap();
        assert!(hsl.stops.len() >= 5, "expected sampled hue sweep: {hsl:?}");
        let mid = hsl
            .stops
            .iter()
            .find(|s| s.position == Some(percentage(0.5).into()))
            .expect("midpoint stop");
        assert_eq!(mid.color, color("cyan").unwrap());

        let oklch = gradient("conic-gradient(in oklch longer hue, red, red)").unwrap();
        assert!(
            oklch.stops.len() >= 5,
            "expected sampled oklch sweep: {oklch:?}"
        );
        let oklch_mid = oklch
            .stops
            .iter()
            .find(|s| s.position == Some(percentage(0.5).into()))
            .expect("oklch midpoint stop");
        assert_eq!(
            oklch_mid.color,
            color("color-mix(in oklch longer hue, red, red)").unwrap()
        );

        // An equal chromatic pair inside a multi-stop gradient also sweeps 360°.
        let multi =
            gradient("linear-gradient(in hsl longer hue, red 0%, red 50%, blue 100%)").unwrap();
        let quarter = multi
            .stops
            .iter()
            .find(|s| s.position == Some(percentage(0.25).into()))
            .expect("quarter stop inside equal-color span");
        assert_eq!(quarter.color, color("cyan").unwrap());

        // Equal stops with `shorter hue`, achromatic stops, and single-stop
        // solid gradients stay unsubdivided.
        assert_eq!(
            gradient("linear-gradient(in hsl shorter hue, red, red)")
                .unwrap()
                .stops
                .len(),
            2
        );
        assert_eq!(
            gradient("linear-gradient(in hsl longer hue, gray, gray)")
                .unwrap()
                .stops
                .len(),
            2
        );
        assert_eq!(
            gradient("linear-gradient(in hsl longer hue, red)")
                .unwrap()
                .stops
                .len(),
            2
        );
    }

    #[test]
    fn gradient_non_ascii() {
        // A character that ends the three bytes read for `in ` is no
        // keyword: the value is rejected, not a panic.
        for css in [
            "linear-gradient(90deg，red, blue)",
            "linear-gradient(€, red, blue)",
            "radial-gradient(aé, red, blue)",
        ] {
            assert_eq!(gradient(css), None, "{css}");
        }
    }

    #[test]
    fn gradient_stop_positions() {
        let at = |g: &Gradient| g.stops.iter().map(|s| s.position).collect::<Vec<_>>();
        let fraction = |f: f32| DefiniteLength::from(percentage(f));
        let points = |p: f32| DefiniteLength::from(px(p));
        let g = gradient("repeating-linear-gradient(90deg, red 0px, blue 10px)").unwrap();
        assert!(g.repeating);
        assert_eq!(at(&g), [Some(fraction(0.0)), Some(points(10.0))]);
        // Lengths in every unit, mixed with percentages; two positions
        // make a band.
        let g = gradient("linear-gradient(red 0 1rem, blue 50%, green 2pt)").unwrap();
        assert_eq!(
            at(&g),
            [
                Some(fraction(0.0)),
                Some(points(16.0)),
                Some(fraction(0.5)),
                Some(points(8.0 / 3.0))
            ]
        );
        let g = gradient("radial-gradient(circle, red 4px, blue 20px)").unwrap();
        assert_eq!(at(&g), [Some(points(4.0)), Some(points(20.0))]);
        // Conic stops are angles (as fractions of a turn) or percentages.
        let g = gradient("conic-gradient(red 0deg 90deg, blue 0.5turn, green 75%)").unwrap();
        assert_eq!(
            at(&g),
            [
                Some(fraction(0.0)),
                Some(fraction(0.25)),
                Some(fraction(0.5)),
                Some(fraction(0.75))
            ]
        );
        assert!(gradient("conic-gradient(red 10px, blue)").is_none());
        assert!(gradient("linear-gradient(red 90deg, blue)").is_none());
        assert!(gradient("linear-gradient(red 0 10px 20px, blue)").is_none());
    }

    #[test]
    fn gradient_negative_stop_fixup() {
        let fraction = |f: f32| DefiniteLength::from(percentage(f));
        let red = color("red").unwrap();
        let yellow = color("yellow").unwrap();
        let blue = color("blue").unwrap();

        // CSS Images 4 §3.4.3: a negative first stop stays negative and an
        // unplaced stop between -50% and 50% lands at 0%, not 25%.
        let g = gradient("linear-gradient(in oklab, red -50%, yellow, blue 50%)").unwrap();
        assert_eq!(g.stops[0].color, red);
        assert_eq!(g.stops[0].position, Some(fraction(-0.5)));
        let mid = g.stops.iter().find(|s| s.color == yellow).unwrap();
        assert_eq!(mid.position, Some(fraction(0.0)));
        let last = g.stops.last().unwrap();
        assert_eq!(last.color, blue);
        assert_eq!(last.position, Some(fraction(0.5)));
        let pos: Vec<f32> = g
            .stops
            .iter()
            .map(|s| match s.position {
                Some(DefiniteLength::Fraction(f)) => f.0,
                other => panic!("expected fraction stop, got {other:?}"),
            })
            .collect();
        assert!(pos.iter().all(|p| p.is_finite()));
        assert!(pos.windows(2).all(|w| w[0] <= w[1]));

        // Step 2 clamps a decreasing negative stop to the preceding stop (-20%),
        // not to 0%.
        let g = gradient("linear-gradient(in oklab, red -20%, blue -50%)").unwrap();
        assert_eq!(
            g.stops,
            [
                ColorStop {
                    color: red,
                    position: Some(fraction(-0.2)),
                },
                ColorStop {
                    color: blue,
                    position: Some(fraction(-0.2)),
                },
            ]
        );

        // Unplaced stop between two negative stops stays negative (-30%).
        let g = gradient("linear-gradient(in oklab, red -50%, yellow, blue -10%)").unwrap();
        assert_eq!(g.stops[0].position, Some(fraction(-0.5)));
        let Some(DefiniteLength::Fraction(mid_pos)) =
            g.stops.iter().find(|s| s.color == yellow).unwrap().position
        else {
            panic!("expected fraction midpoint");
        };
        assert!((mid_pos.0 - (-0.3)).abs() < 1e-6, "got {}", mid_pos.0);
        assert_eq!(g.stops.last().unwrap().position, Some(fraction(-0.1)));

        // Regression guard: omitted first/last stops still default to 0% / 100%,
        // and a negative stop after an omitted first stop clamps to 0%.
        let g = gradient("linear-gradient(in oklab, red, yellow, blue)").unwrap();
        assert_eq!(g.stops[0].position, Some(fraction(0.0)));
        assert_eq!(
            g.stops.iter().find(|s| s.color == yellow).unwrap().position,
            Some(fraction(0.5))
        );
        assert_eq!(g.stops.last().unwrap().position, Some(fraction(1.0)));

        let g = gradient("linear-gradient(in oklab, red, yellow -50%, blue)").unwrap();
        assert_eq!(g.stops[0].color, red);
        assert_eq!(g.stops[0].position, Some(fraction(0.0)));
        assert_eq!(g.stops[1].color, yellow);
        assert_eq!(g.stops[1].position, Some(fraction(0.0)));
        assert_eq!(g.stops.last().unwrap().color, blue);
        assert_eq!(g.stops.last().unwrap().position, Some(fraction(1.0)));

        // Mixed absolute lengths bypass `spread_positions` without leaking non-finite values.
        let g = gradient("linear-gradient(in oklab, red -20px, yellow, blue 50px)").unwrap();
        assert_eq!(g.stops[0].position, Some(DefiniteLength::from(px(-20.0))));
        assert_eq!(g.stops[1].position, None);
        assert_eq!(g.stops[2].position, Some(DefiniteLength::from(px(50.0))));

        // Direct empty-slice guard on `spread_positions`.
        spread_positions(&mut []);
    }

    #[test]
    fn gradient_interpolates_between_zero_and_absolute_length_stops() {
        let mid_oklab = color("color-mix(in oklab, red, blue)").unwrap();

        // `0px` (normalized to `Fraction(0.0)`) paired with a positive length stop.
        let g = gradient("linear-gradient(in oklab, red 0px, blue 100px)").unwrap();
        assert!(
            g.stops.len() > 2,
            "expected oklab samples, got {:?}",
            g.stops
        );
        let half = g
            .stops
            .iter()
            .find(|s| s.position == Some(DefiniteLength::from(px(50.0))))
            .expect("midpoint at 50px");
        assert_eq!(half.color, mid_oklab);

        // Negative length stop paired with `0px`.
        let g = gradient("linear-gradient(in oklab, red -50px, blue 0px)").unwrap();
        assert!(
            g.stops.len() > 2,
            "expected oklab samples, got {:?}",
            g.stops
        );
        let half = g
            .stops
            .iter()
            .find(|s| s.position == Some(DefiniteLength::from(px(-25.0))))
            .expect("midpoint at -25px");
        assert_eq!(half.color, mid_oklab);

        // Decreasing pair (`0px` then `-20px`) must not emit out-of-order samples.
        let g = gradient("linear-gradient(in oklab, red 0px, blue -20px)").unwrap();
        assert_eq!(g.stops.len(), 2);

        // Non-zero fraction paired with an absolute length still cannot be resolved statically.
        let g = gradient("linear-gradient(in oklab, red 50%, blue 100px)").unwrap();
        assert_eq!(g.stops.len(), 2);
    }

    #[test]
    fn rejects_invalid_gradient_geometry_tokens() {
        for bad in [
            // Linear: empty, duplicate, contradictory, trailing, or unknown tokens.
            "linear-gradient(to, red, blue)",
            "linear-gradient(to nowhere, red, blue)",
            "linear-gradient(to top top, red, blue)",
            "linear-gradient(to top bottom, red, blue)",
            "linear-gradient(to left right, red, blue)",
            "linear-gradient(to top left right, red, blue)",
            "linear-gradient(to top right bottom, red, blue)",
            "linear-gradient(45deg garbage, red, blue)",
            "linear-gradient(45deg to right, red, blue)",
            "linear-gradient(45deg 90deg, red, blue)",
            "linear-gradient(0 garbage, red, blue)",
            "linear-gradient(45deg garbage in oklab, red, blue)",
            "linear-gradient(to top bottom in oklch, red, blue)",
            // Radial: trailing, unsupported lengths, duplicate shape/size, empty/bad `at`.
            "radial-gradient(circle garbage, red, blue)",
            "radial-gradient(circle 50px, red, blue)",
            "radial-gradient(circle ellipse, red, blue)",
            "radial-gradient(circle circle, red, blue)",
            "radial-gradient(closest-side farthest-corner, red, blue)",
            "radial-gradient(closest-side closest-side, red, blue)",
            "radial-gradient(circle at, red, blue)",
            "radial-gradient(at, red, blue)",
            "radial-gradient(at 25% 75% circle, red, blue)",
            "radial-gradient(circle at left right, red, blue)",
            "radial-gradient(circle at top bottom, red, blue)",
            "radial-gradient(circle at center garbage, red, blue)",
            "radial-gradient(circle at 25% 75% 50%, red, blue)",
            "radial-gradient(circle at top 25%, red, blue)",
            "radial-gradient(circle at 25% left, red, blue)",
            "radial-gradient(circle at center at top, red, blue)",
            "radial-gradient(in oklab circle garbage, red, blue)",
            "radial-gradient(circle red, blue)",
            // Conic: trailing, duplicate `from`, invalid angle, empty/bad `at`.
            "conic-gradient(from, red, blue)",
            "conic-gradient(from garbage, red, blue)",
            "conic-gradient(from 90deg garbage, red, blue)",
            "conic-gradient(from 90deg 45deg, red, blue)",
            "conic-gradient(from 90deg from 45deg, red, blue)",
            "conic-gradient(from 90deg at, red, blue)",
            "conic-gradient(at, red, blue)",
            "conic-gradient(at center from 90deg, red, blue)",
            "conic-gradient(from 90deg at left right, red, blue)",
            "conic-gradient(from 90deg at center garbage, red, blue)",
            "conic-gradient(in oklab from 90deg garbage, red, blue)",
        ] {
            assert!(gradient(bad).is_none(), "{bad}");
        }
        assert!(position(&[]).is_none());
        assert!(position(&["left", "right"]).is_none());
        assert!(position(&["top", "bottom"]).is_none());
        assert!(position(&["top", "25%"]).is_none());
        assert!(position(&["25%", "left"]).is_none());
        assert!(position(&["center", "center", "center"]).is_none());
    }

    #[test]
    fn gradient_geometry_valid_forms() {
        let g = gradient("linear-gradient(in oklab, red, blue)").unwrap();
        assert_eq!(g.kind, GradientKind::Linear { angle: deg(180.0) });
        assert!(g.stops.len() > 2);

        let g = gradient("linear-gradient(in oklch, red, blue)").unwrap();
        assert_eq!(g.kind, GradientKind::Linear { angle: deg(180.0) });
        assert!(g.stops.len() > 2);

        for css in [
            "linear-gradient(to top right, red, blue)",
            "linear-gradient(to right top, red, blue)",
        ] {
            assert_eq!(
                gradient(css).unwrap().kind,
                GradientKind::LinearCorner {
                    right: true,
                    bottom: false,
                },
                "{css}"
            );
        }

        assert_eq!(
            gradient("linear-gradient(45deg, red, blue)").unwrap().kind,
            GradientKind::Linear { angle: deg(45.0) }
        );
        assert_eq!(
            gradient("linear-gradient(red, blue)").unwrap().stops.len(),
            2
        );

        assert_eq!(
            gradient("radial-gradient(circle closest-side at 25% 75%, red, blue)")
                .unwrap()
                .kind,
            GradientKind::Radial {
                circle: true,
                size: GradientSize::ClosestSide,
                x: percentage(0.25),
                y: percentage(0.75),
            }
        );
        assert_eq!(
            gradient("radial-gradient(closest-side circle at top left, red, blue)")
                .unwrap()
                .kind,
            GradientKind::Radial {
                circle: true,
                size: GradientSize::ClosestSide,
                x: percentage(0.0),
                y: percentage(0.0),
            }
        );
        assert_eq!(
            gradient("radial-gradient(circle at left 25%, red, blue)")
                .unwrap()
                .kind,
            GradientKind::Radial {
                circle: true,
                size: GradientSize::FarthestCorner,
                x: percentage(0.0),
                y: percentage(0.25),
            }
        );
        assert_eq!(
            gradient("radial-gradient(circle at 25% top, red, blue)")
                .unwrap()
                .kind,
            GradientKind::Radial {
                circle: true,
                size: GradientSize::FarthestCorner,
                x: percentage(0.25),
                y: percentage(0.0),
            }
        );
        let g = gradient("radial-gradient(red 10%, blue)").unwrap();
        assert_eq!(g.stops[0].position, Some(percentage(0.1).into()));

        assert_eq!(
            gradient("conic-gradient(from 90deg at center, red, blue)")
                .unwrap()
                .kind,
            GradientKind::Conic {
                from: deg(90.0),
                x: percentage(0.5),
                y: percentage(0.5),
            }
        );
        assert_eq!(
            gradient("conic-gradient(at 25% 75%, red, blue)")
                .unwrap()
                .kind,
            GradientKind::Conic {
                from: deg(0.0),
                x: percentage(0.25),
                y: percentage(0.75),
            }
        );
        let g = gradient("conic-gradient(red 0deg, blue 180deg)").unwrap();
        assert_eq!(g.stops.len(), 2);
        assert_eq!(g.stops[1].position, Some(percentage(0.5).into()));
    }

    #[test]
    fn filter_lists() {
        let f = filters("blur(4px) brightness(120%) hue-rotate(90deg) drop-shadow(0 1px 2px #000)")
            .unwrap();
        assert_eq!(f[0], Filter::Blur(px(4.0)));
        assert_eq!(f[1], Filter::Brightness(1.2));
        assert_eq!(f[2], Filter::HueRotate(deg(90.0)));
        assert!(matches!(
            f[3],
            Filter::DropShadow {
                blur: crate::geometry::Points(2.0),
                ..
            }
        ));
    }

    #[test]
    fn filter_rejects_negative_and_non_finite_arguments() {
        for bad in [
            "blur(-4px)",
            "blur(-0.5rem)",
            "blur(-1)",
            "blur(NaN)",
            "blur(inf)",
            "blur(3e38rem)",
            "brightness(-1)",
            "brightness(-50%)",
            "brightness(NaN)",
            "brightness(inf)",
            "brightness(-inf)",
            "contrast(-0.5)",
            "contrast(-10%)",
            "contrast(NaN%)",
            "grayscale(-0.5)",
            "grayscale(-10%)",
            "invert(-0.1)",
            "invert(-10%)",
            "opacity(-0.2)",
            "opacity(-20%)",
            "opacity(inf%)",
            "saturate(-2)",
            "saturate(-100%)",
            "sepia(-1)",
            "sepia(-100%)",
            "hue-rotate(NaNdeg)",
            "hue-rotate(3e38turn)",
            "blur(4px) brightness(-0.5)",
        ] {
            assert_eq!(filters(bad), None, "{bad}");
        }

        // `hue-rotate()` allows negative angles (CSS Filter Effects 1 §5).
        assert_eq!(
            filters("hue-rotate(-90deg)"),
            Some(vec![Filter::HueRotate(deg(-90.0))])
        );
        assert_eq!(
            filters("hue-rotate(-0.25turn)"),
            Some(vec![Filter::HueRotate(deg(-90.0))])
        );

        // Zero, empty defaults, and >100% clamping stay valid.
        assert_eq!(
            filters("blur() blur(0px) brightness(0) contrast(0%) saturate(0)"),
            Some(vec![
                Filter::Blur(px(0.0)),
                Filter::Blur(px(0.0)),
                Filter::Brightness(0.0),
                Filter::Contrast(0.0),
                Filter::Saturate(0.0),
            ])
        );
        assert_eq!(
            filters("grayscale(0) grayscale(150%) invert(2) opacity(150%) sepia(200%)"),
            Some(vec![
                Filter::Grayscale(0.0),
                Filter::Grayscale(1.0),
                Filter::Invert(1.0),
                Filter::Opacity(1.0),
                Filter::Sepia(1.0),
            ])
        );
        assert_eq!(filter_list(""), Some(Vec::new()));
        assert_eq!(filter_list("none"), Some(Vec::new()));
    }

    #[test]
    fn shadow_syntax_validation() {
        // `drop-shadow()` rejects `inset`, a 4th spread length (even `0px`),
        // and negative blur radii (CSS Filter Effects 1 §5.4).
        for bad in [
            "drop-shadow(inset 2px 2px 4px red)",
            "drop-shadow(inset 2px 2px 4px 8px red)",
            "drop-shadow(2px 2px 4px 8px red)",
            "drop-shadow(2px 2px 4px 0px red)",
            "drop-shadow(2px 2px 4px 0 red)",
            "drop-shadow(2px 2px -4px red)",
            "drop-shadow(2px 2px 4px red) drop-shadow(2px 2px 4px 0px blue)",
        ] {
            assert_eq!(filters(bad), None, "{bad}");
        }
        assert_eq!(
            filter_list("drop-shadow(-2px -3px 4px red)"),
            Some(vec![(
                Filter::DropShadow {
                    offset_x: px(-2.0),
                    offset_y: px(-3.0),
                    blur: px(4.0),
                    color: color("red").unwrap(),
                },
                true,
            )])
        );
        assert_eq!(
            filter_list("drop-shadow(2px 2px 0px)"),
            Some(vec![(
                Filter::DropShadow {
                    offset_x: px(2.0),
                    offset_y: px(2.0),
                    blur: px(0.0),
                    color: Color(0x0000_00ff),
                },
                false,
            )])
        );

        // `text-shadow` rejects `inset`, a 4th spread length (even `0px`),
        // and negative blur radii (CSS Text Decoration 3 §4).
        for bad in [
            "inset 0 1px 2px red",
            "0 1px 2px 0px red",
            "0 1px 2px 0 red",
            "0 1px 2px 4px red",
            "0 1px 2px red, 0 2px 4px 0px black",
            "0 1px -2px red",
        ] {
            assert_eq!(text_shadows(bad), None, "{bad}");
        }
        assert_eq!(text_shadows("-2px -3px 0px red").unwrap().len(), 1);

        // `box-shadow` still allows `inset`, 4 lengths, and negative spread,
        // while rejecting negative blur radii and duplicate `inset`.
        let valid = box_shadows("inset -2px 3px 0px -1px red").unwrap();
        assert_eq!(valid.len(), 1);
        assert!(valid[0].inset);
        assert_eq!(
            (
                valid[0].offset_x,
                valid[0].offset_y,
                valid[0].blur,
                valid[0].spread
            ),
            (px(-2.0), px(3.0), px(0.0), px(-1.0))
        );
        for bad in [
            "0 1px -2px red",
            "0 1px -2px 3px red",
            "inset inset 0 1px red",
        ] {
            assert_eq!(box_shadows(bad), None, "{bad}");
        }
    }

    #[test]
    fn units() {
        assert_eq!(length("0.5rem"), Some(8.0));
        // CSS's absolute units: 1pt is 1/72 of an inch, 4/3 of a pixel.
        assert_eq!(length("12pt"), Some(16.0));
        assert_eq!(angle("0.25turn"), Some(90.0));
        // Units are ASCII case-insensitive, as CSS's keywords are.
        assert_eq!(length("4PX"), Some(4.0));
        assert_eq!(length("0.5Rem"), Some(8.0));
        assert_eq!(length("12PT"), Some(16.0));
        assert_eq!(angle("45DEG"), Some(45.0));
        assert_eq!(angle("100Grad"), Some(90.0));
        assert_eq!(angle("0.25TURN"), Some(90.0));
        assert!(angle("1RAD").is_some());
        assert_eq!(color("hsl(120DEG 100% 50%)"), color("hsl(120deg 100% 50%)"));
        assert_eq!(length("4pxx"), None);
        assert_eq!(length("é"), None);
        assert_eq!(words("a rgb(0 0 0) b"), ["a", "rgb(0 0 0)", "b"]);
        assert_eq!(split_top("a(1,2), b", ','), ["a(1,2)", "b"]);
    }
}
