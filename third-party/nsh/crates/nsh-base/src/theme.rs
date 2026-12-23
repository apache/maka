//! The theme of NSH apps' UI: shadcn/ui's design tokens, exactly. The
//! surfaces and roles (`background`, `card`, `popover`, `primary`,
//! `secondary`, `muted`, `accent`), each with the color of what is drawn on
//! it (`-foreground`), `destructive`, `border`, `input`, `ring`, the charts'
//! colors (`chart-1` to `chart-5`), the sidebar's (`sidebar`, ...), each
//! with a light and a dark value, and the corner radius (`radius`): the
//! fields of [`Theme`], with its fonts, Tailwind's `font-sans` and
//! `font-mono`, which the default leaves to the system.
//!
//! A theme file is shadcn's `cssVars`, as a registry item has them (what
//! tweakcn and shadcn's themes export): `{ "cssVars": { "theme": { … },
//! "light": { "primary": "oklch(0.205 0 0)", … }, "dark": { … } } }`,
//! values as CSS writes them (colors, `var(--ring)`, `color-mix()`,
//! lengths in `rem` or `px` with `var()` and `calc()`, unitless numbers, font
//! family lists; a number keeps whether it was written without a length
//! unit, [`Tokens::is_unitless`], so a unitless `text-sm--line-height` is a
//! multiple of the size, as in CSS). An app's
//! (`nsh.json` `"theme"`) goes over the default ([`DEFAULT_THEME`], shadcn's
//! `neutral`); names it adds (`surface`, `up`, `radius-card`) are the app's
//! own tokens, as variables a CSS theme adds are.
//!
//! The core keeps the result as design tokens ([`Tokens`]), which Tailwind
//! classes name (`bg-primary`, `bg-up/30`, `rounded-(--radius)`) and TS
//! reads (`token()` of `nsh`); it reads `nsh.json`'s theme with
//! [`tokens_of`], which `nsh/base`'s registry brings. What draws with them
//! is the app's: no component of `nsh/base` reads them, but for the code colors of the
//! `syntax` group ([`crate::syntax`]) and the
//! default reading typography of `TextView`.

use std::sync::{Arc, LazyLock};

use nsh_core::{
    Color, FamilyName, JsonValue,
    color::Hsla,
    element::{AdaptiveColor, FONT_MONO, FONT_SANS, SharedString, Tokens},
    geometry::{Points, px},
};
use rustc_hash::{FxHashMap, FxHashSet};

/// The default theme file: shadcn/ui's `neutral` theme.
pub const DEFAULT_THEME: &str = include_str!("default-theme.json");

static DEFAULT: LazyLock<Theme> = LazyLock::new(|| Theme::of(Arc::new(DEFAULT_TOKENS.clone())));

/// Points per `rem`, as Tailwind's theme has them.
const REM: f32 = 16.0;

/// A theme file that does not parse.
#[derive(Debug, Clone, PartialEq)]
pub struct ThemeError(pub String);

impl std::fmt::Display for ThemeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ThemeError {}

nsh_core::pooled_thread_local! {
    /// The theme of the tokens last read: `theme()` makes one only when
    /// the tokens change.
    static CURRENT: std::cell::RefCell<Option<Arc<Theme>>> = const { std::cell::RefCell::new(None) };
}

/// The theme the app is drawn with (reading it subscribes: a new theme
/// reaches what read it).
pub fn theme() -> Arc<Theme> {
    let tokens = nsh_core::element::tokens();
    CURRENT.with_borrow_mut(|current| match current {
        Some(theme) if Arc::ptr_eq(&theme.tokens, &tokens) => theme.clone(),
        _ => current.insert(Arc::new(Theme::of(tokens))).clone(),
    })
}

/// The tokens of theme file `json` over the default's (`None`: the
/// default's); what it cannot read is logged and left out.
pub fn tokens_of(json: Option<&str>) -> Result<Tokens, String> {
    let (tokens, ignored) = read_tokens(json)?;
    for what in ignored {
        log::warn!("theme: {what}, ignored");
    }
    Ok(tokens)
}

/// [`tokens_of`] with what it left out: how the core reads `nsh.json`'s
/// `"theme"`, and checks one an app sets while it runs (`setTheme`)
/// ([`nsh_core::element::Registry::tokens_from`]).
pub(crate) fn read_tokens(json: Option<&str>) -> Result<(Tokens, Vec<String>), String> {
    match json {
        Some(json) => {
            let (theme, ignored) = Theme::from_json_lenient(json).map_err(|e| e.0)?;
            Ok((theme.into_tokens(), ignored))
        }
        None => Ok((Theme::default().into_tokens(), Vec::new())),
    }
}

macro_rules! theme {
    ($( $(#[doc = $doc:literal])* $name:ident = $key:literal ),* $(,)?) => {
        /// A theme: shadcn/ui's tokens, each a field, and the app's own
        /// ones by name ([`Theme::color`], [`Theme::number`],
        /// [`Theme::font`]).
        #[derive(Debug, Clone, PartialEq)]
        #[non_exhaustive]
        pub struct Theme {
            $(
                $(#[doc = $doc])*
                #[doc = concat!("\n\nToken `", $key, "`.")]
                pub $name: AdaptiveColor,
            )*
            /// The corner radius.
            ///
            /// Token `radius`.
            pub radius: Points,
            /// The app's font family or CSS fallback list, which text is drawn
            /// with unless it sets its own (`None`: the system's): Tailwind's
            /// `--font-sans`, which a theme may set.
            ///
            /// Token `font-sans`.
            pub font_sans: Option<SharedString>,
            /// The monospaced font family or CSS fallback list (`None`: the
            /// system's): Tailwind's `--font-mono`.
            ///
            /// Token `font-mono`.
            pub font_mono: Option<SharedString>,
            tokens: Arc<Tokens>,
        }

        impl Theme {
            /// The theme of `tokens`: shadcn's tokens they leave out
            /// (an embedding app's may) are the default's.
            fn of(tokens: Arc<Tokens>) -> Self {
                let default = |name: &str| DEFAULT_TOKENS.color(name);
                let color = |name: &str| {
                    tokens
                        .color(name)
                        .or_else(|| default(name))
                        .unwrap_or(AdaptiveColor::TRANSPARENT)
                };
                Theme {
                    $( $name: color($key), )*
                    radius: px(tokens
                        .number("radius")
                        .or_else(|| DEFAULT_TOKENS.number("radius"))
                        .unwrap_or(0.0)),
                    font_sans: tokens.font(FONT_SANS).cloned().map(SharedString::from),
                    font_mono: tokens.font(FONT_MONO).cloned().map(SharedString::from),
                    tokens,
                }
            }
        }
    };
}

/// The default theme's tokens, which [`Theme::of`] falls back on (the
/// default [`Theme`] is made of them).
static DEFAULT_TOKENS: LazyLock<Tokens> = LazyLock::new(|| {
    let mut tokens = Tokens::default();
    let ignored = apply(&mut tokens, DEFAULT_THEME).expect("the default theme parses");
    debug_assert!(ignored.is_empty(), "the default theme: {ignored:?}");
    tokens
});

theme! {
    /// The app's background.
    background = "background",
    /// Text and icons on [`Theme::background`].
    foreground = "foreground",
    /// Cards.
    card = "card",
    /// Text on [`Theme::card`].
    card_foreground = "card-foreground",
    /// Popovers, menus, tooltips.
    popover = "popover",
    /// Text on [`Theme::popover`].
    popover_foreground = "popover-foreground",
    /// The main action.
    primary = "primary",
    /// Text on [`Theme::primary`].
    primary_foreground = "primary-foreground",
    /// Secondary actions.
    secondary = "secondary",
    /// Text on [`Theme::secondary`].
    secondary_foreground = "secondary-foreground",
    /// Muted surfaces.
    muted = "muted",
    /// Secondary text: hints, captions, placeholders.
    muted_foreground = "muted-foreground",
    /// What is hovered or focused: menu items, list rows.
    accent = "accent",
    /// Text on [`Theme::accent`].
    accent_foreground = "accent-foreground",
    /// Destructive actions and errors.
    destructive = "destructive",
    /// Borders and dividers.
    border = "border",
    /// The borders of inputs.
    input = "input",
    /// Focus rings.
    ring = "ring",
    /// A chart's first series.
    chart_1 = "chart-1",
    /// A chart's second series.
    chart_2 = "chart-2",
    /// A chart's third series.
    chart_3 = "chart-3",
    /// A chart's fourth series.
    chart_4 = "chart-4",
    /// A chart's fifth series.
    chart_5 = "chart-5",
    /// The sidebar.
    sidebar = "sidebar",
    /// Text on [`Theme::sidebar`].
    sidebar_foreground = "sidebar-foreground",
    /// The sidebar's main action.
    sidebar_primary = "sidebar-primary",
    /// Text on [`Theme::sidebar_primary`].
    sidebar_primary_foreground = "sidebar-primary-foreground",
    /// What is hovered or focused in the sidebar.
    sidebar_accent = "sidebar-accent",
    /// Text on [`Theme::sidebar_accent`].
    sidebar_accent_foreground = "sidebar-accent-foreground",
    /// The sidebar's borders.
    sidebar_border = "sidebar-border",
    /// Focus rings in the sidebar.
    sidebar_ring = "sidebar-ring",
}

impl Default for Theme {
    /// The default theme ([`DEFAULT_THEME`]).
    fn default() -> Self {
        DEFAULT.clone()
    }
}

impl Theme {
    /// The default theme with theme file `json` over it. What it cannot
    /// read (a section or value of a form it does not know, a color naming
    /// itself) is left out and the rest applies: a bundle made by a newer
    /// NSH keeps its theme on an older runtime. Only text that is not JSON
    /// is an error.
    pub fn from_json(json: &str) -> Result<Self, ThemeError> {
        Self::from_json_lenient(json).map(|(theme, _)| theme)
    }

    /// [`Theme::from_json`], with what it left out, which the toolchain
    /// warns of (a newer NSH's, or a typo) and the runtime logs.
    pub fn from_json_lenient(json: &str) -> Result<(Self, Vec<String>), ThemeError> {
        let mut tokens = DEFAULT_TOKENS.clone();
        let ignored = apply(&mut tokens, json)?;
        Ok((Self::of(Arc::new(tokens)), ignored))
    }

    /// The color named `name` (any the theme sets: shadcn's, the app's).
    pub fn color(&self, name: &str) -> Option<AdaptiveColor> {
        self.tokens.color(name)
    }

    /// The highlight of a selection, the one every component draws: the
    /// app's `selection` color if the theme sets one, else `primary` at
    /// 22 %.
    pub fn selection(&self) -> AdaptiveColor {
        self.color("selection")
            .unwrap_or_else(|| self.primary.opacity(0.22))
    }

    /// The number named `name` (any the theme sets).
    pub fn number(&self, name: &str) -> Option<f32> {
        self.tokens.number(name)
    }

    /// The font family named `name` (any the theme sets; its sans and mono
    /// ones are [`Theme::font_sans`] and [`Theme::font_mono`]).
    pub fn font(&self, name: &str) -> Option<Arc<str>> {
        self.tokens.font(name).cloned()
    }

    /// Sets the color named `name` (one of shadcn's sets its field).
    pub fn set_color(&mut self, name: &str, color: AdaptiveColor) {
        self.edit(|t| t.set_color(name, color));
    }

    /// Sets the number named `name` (`radius` sets its field).
    pub fn set_number(&mut self, name: &str, value: f32) {
        self.edit(|t| t.set_number(name, value));
    }

    /// Sets the font family named `name`.
    pub fn set_font(&mut self, name: &str, family: impl Into<Arc<str>>) {
        self.edit(|t| t.set_font(name, family));
    }

    /// Its design tokens.
    pub fn tokens(&self) -> &Tokens {
        &self.tokens
    }

    /// Its design tokens, for the core ([`nsh_core::element::Root::tokens`],
    /// an engine's host theme).
    pub fn into_tokens(self) -> Tokens {
        Arc::unwrap_or_clone(self.tokens)
    }

    /// Changes the tokens with `f`, and the fields with them.
    fn edit(&mut self, f: impl FnOnce(&mut Tokens)) {
        let mut tokens = std::mem::take(&mut self.tokens);
        f(Arc::make_mut(&mut tokens));
        *self = Self::of(tokens);
    }
}

impl From<Theme> for Tokens {
    fn from(theme: Theme) -> Self {
        theme.into_tokens()
    }
}

/// A CSS color.
fn color(value: &str) -> Option<Hsla> {
    Color::parse(value).map(Hsla::from)
}

/// Maximum combined nesting depth of variable lookups, `var()` fallbacks,
/// `calc()`, and parenthesized sub-expressions.
const MAX_EXPR_DEPTH: usize = 64;

/// Whether `c` is a CSS identifier character (matching CSS Syntax Level 3).
fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_') || !c.is_ascii()
}

/// The slice immediately after the closing `)` matching the first `(` (where
/// `rest` begins right after that `(`), or `None` if unclosed.
fn suffix_after_call(rest: &str) -> Option<&str> {
    let mut depth = 1usize;
    for (i, c) in rest.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return Some(&rest[i + 1..]);
        }
    }
    None
}

/// Whether `s` contains a `)` without a matching `(` before it.
fn has_unmatched_close(s: &str) -> bool {
    let mut depth = 0usize;
    for c in s.chars() {
        match c {
            '(' => depth += 1,
            ')' => {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    false
}

/// Whether `suffix` immediately after a CSS function's closing `)` is an
/// attached bare identifier other than `inset` (a typo like `rgb(...)garbage`
/// rather than a shadow component).
fn attached_identifier(suffix: &str) -> bool {
    let end = suffix.find(|c| !is_ident_char(c)).unwrap_or(suffix.len());
    let (name, tail) = suffix.split_at(end);
    name.trim_start_matches('-')
        .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || !c.is_ascii())
        && !name.eq_ignore_ascii_case("inset")
        && !tail.starts_with(['(', '\\'])
}

/// Whether `value` is written as a color function or standalone `var()`,
/// excluding `calc()`.
fn written_as_color_or_var(value: &str) -> bool {
    matches!(
        unreadable_reason(value),
        Some("is no color" | "is no color or number")
    )
}

/// Why `value` is listed in `ignored` when it parsed as neither a color nor a
/// number (`None`: a CSS value of no kind a token has, such as a shadow or a
/// length in `em`, left out without a warning).
fn unreadable_reason(value: &str) -> Option<&'static str> {
    let value = value.trim();
    if value.starts_with('#') {
        return Some("is no color");
    }
    let (function, rest) = value.split_once('(')?;
    let name = function.trim();
    let stands_alone = match suffix_after_call(rest) {
        None => true,
        Some(s) => s.is_empty() || has_unmatched_close(s) || attached_identifier(s),
    };
    if !stands_alone {
        return None;
    }
    if name.eq_ignore_ascii_case("var") {
        return Some("is no color or number");
    }
    if ["calc", "min", "max", "clamp"]
        .iter()
        .any(|f| name.eq_ignore_ascii_case(f))
    {
        return Some("is no number");
    }
    let color_fn = matches!(
        name.to_ascii_lowercase().as_str(),
        "rgb"
            | "rgba"
            | "hsl"
            | "hsla"
            | "hwb"
            | "lab"
            | "lch"
            | "oklab"
            | "oklch"
            | "color"
            | "color-mix"
            | "light-dark"
    );
    color_fn.then_some("is no color")
}

/// Prefixes an indirect error from a referenced token with the top-level
/// token `owner` being resolved.
fn qualify_error(owner: &str, err: ThemeError) -> ThemeError {
    let prefix = format!("`{owner}`");
    if err.0.starts_with(&prefix) {
        err
    } else {
        ThemeError(format!("{prefix}: {}", err.0))
    }
}

/// Finds the first ASCII case-insensitive standalone `var(` in `s` (not
/// preceded by an identifier character or backslash, so `foo-var(...)` stays
/// untouched).
fn find_var_open(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    for (i, w) in bytes.windows(4).enumerate() {
        if w.eq_ignore_ascii_case(b"var(")
            && !s[..i]
                .chars()
                .next_back()
                .is_some_and(|c| is_ident_char(c) || c == '\\')
        {
            return Some(i);
        }
    }
    None
}

/// Splits a `var(...)` call starting right after `var(` into the variable name
/// without `--`, its optional fallback text, and the byte length consumed
/// including the closing `)`.
fn parse_var_call<'a>(
    name: &str,
    after_open: &'a str,
) -> Result<(&'a str, Option<&'a str>, usize), ThemeError> {
    let mut depth = 1usize;
    let end = after_open
        .char_indices()
        .find(|&(_, c)| {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            depth == 0
        })
        .map(|(i, _)| i)
        .ok_or_else(|| ThemeError(format!("`{name}`: unclosed var()")))?;
    let args = &after_open[..end];
    let (raw_var, fallback) = match args.split_once(',') {
        Some((v, f)) => (v.trim(), Some(f.trim())),
        None => (args.trim(), None),
    };
    let Some(var) = raw_var
        .strip_prefix("--")
        .filter(|v| !v.is_empty() && v.chars().all(is_ident_char))
    else {
        return Err(ThemeError(format!(
            "`{name}`: var() names no `--` variable"
        )));
    };
    Ok((var, fallback, end + 1))
}

/// What a number token is: a length (written in `px` or `rem`), a unitless
/// number (`1.4286`), or, when its parts mix them as CSS would refuse
/// (`calc(4px + 1)`), unknown, which is kept as a length, as every number
/// was before tokens had kinds.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Length,
    Unitless,
    Unknown,
}

impl Kind {
    /// The kind of `a + b`, `a - b` and of a comparison's arguments: the
    /// same kind in, that kind out.
    fn same(self, other: Kind) -> Kind {
        if self == other { self } else { Kind::Unknown }
    }

    /// The kind of `a * b`, or of `a / b` (`divide`), as CSS's typed
    /// arithmetic has it: a length scaled by a number stays a length, a
    /// length divided by one is a number.
    fn times(self, other: Kind, divide: bool) -> Kind {
        match (self, other) {
            (Kind::Unitless, Kind::Unitless) => Kind::Unitless,
            (Kind::Length, Kind::Unitless) => Kind::Length,
            (Kind::Unitless, Kind::Length) if !divide => Kind::Length,
            (Kind::Length, Kind::Length) if divide => Kind::Unitless,
            _ => Kind::Unknown,
        }
    }
}

/// A number token's value in points (or bare, when unitless), and its kind.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Number {
    value: f32,
    kind: Kind,
}

impl Number {
    fn new(value: f32, kind: Kind) -> Self {
        Self { value, kind }
    }

    /// `base`'s number `name`: unitless when it was written so, else a
    /// length (a Rust host's `set_number`).
    fn of(base: &Tokens, name: &str) -> Option<Self> {
        let kind = if base.is_unitless(name) {
            Kind::Unitless
        } else {
            Kind::Length
        };
        base.number(name).map(|n| Self::new(n, kind))
    }
}

/// The number `name` is in `vars`, with `var(--x[, fallback])` and `calc()`
/// (`+ - * /` over `px`, `rem`, and unitless numbers) resolved in points: the
/// file's, else `base`'s, with what kind it is (a `var()` the kind of what it
/// names). `None` when it is no number. A name that names itself is an
/// error.
fn resolve_number(
    name: &str,
    vars: &FxHashMap<String, String>,
    base: &Tokens,
) -> Result<Option<Number>, ThemeError> {
    let mut seen = FxHashSet::default();
    let mut cache = FxHashMap::default();
    resolve_number_inner(name, vars, base, &mut seen, &mut cache, 0)
        .map(|v| {
            v.map(|n| Number {
                value: if n.value == 0.0 { 0.0 } else { n.value },
                ..n
            })
        })
        .map_err(|e| qualify_error(name, e))
}

fn resolve_number_inner(
    name: &str,
    vars: &FxHashMap<String, String>,
    base: &Tokens,
    seen: &mut FxHashSet<String>,
    cache: &mut FxHashMap<String, Number>,
    depth: usize,
) -> Result<Option<Number>, ThemeError> {
    if let Some(&cached) = cache.get(name) {
        return Ok(Some(cached));
    }
    let Some(value) = vars.get(name) else {
        return Ok(Number::of(base, name));
    };
    if is_font_family_name(name) {
        return Ok(None);
    }
    if !seen.insert(name.to_owned()) {
        return Err(ThemeError(format!("`{name}` names itself")));
    }
    if depth >= MAX_EXPR_DEPTH {
        seen.remove(name);
        return Ok(None);
    }
    let result = NumberParser {
        name,
        input: value,
        pos: 0,
        vars,
        base,
        seen,
        cache,
        depth: depth + 1,
    }
    .parse_value();
    seen.remove(name);
    let value = result?;
    if depth > 0
        && let Some(n) = value
    {
        cache.insert(name.to_owned(), n);
    }
    Ok(value)
}

/// A CSS comparison function a number token may use.
#[derive(Clone, Copy)]
enum Comparison {
    Min,
    Max,
    Clamp,
}

impl Comparison {
    fn open_len(self) -> usize {
        match self {
            Self::Min | Self::Max => "min(".len(),
            Self::Clamp => "clamp(".len(),
        }
    }
}

struct NumberParser<'a> {
    name: &'a str,
    input: &'a str,
    pos: usize,
    vars: &'a FxHashMap<String, String>,
    base: &'a Tokens,
    seen: &'a mut FxHashSet<String>,
    cache: &'a mut FxHashMap<String, Number>,
    depth: usize,
}

impl<'a> NumberParser<'a> {
    fn rest(&self) -> &'a str {
        &self.input[self.pos..]
    }

    fn skip_ws(&mut self) {
        let rest = self.rest();
        let trimmed = rest.trim_start();
        self.pos += rest.len() - trimmed.len();
    }

    fn starts_with_ci(&self, prefix: &str) -> bool {
        self.rest()
            .get(..prefix.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
    }

    fn peek_byte(&self) -> Option<u8> {
        self.input.as_bytes().get(self.pos).copied()
    }

    /// Parses a standalone number token value: a literal length/number,
    /// `var(--x[, fallback])`, `calc(...)`, or `min()`, `max()` or
    /// `clamp()`.
    fn parse_value(&mut self) -> Result<Option<Number>, ThemeError> {
        self.skip_ws();
        let value = if self.starts_with_ci("calc(") {
            self.parse_group("calc(".len())?
        } else if let Some(function) = self.comparison_function() {
            self.parse_comparison(function)?
        } else if self.starts_with_ci("var(") {
            self.parse_var()?
        } else {
            self.parse_signed_literal()
        };
        let Some(value) = value else {
            return Ok(None);
        };
        self.skip_ws();
        Ok((self.pos == self.input.len()).then_some(value))
    }

    fn parse_group(&mut self, open_len: usize) -> Result<Option<Number>, ThemeError> {
        if self.depth >= MAX_EXPR_DEPTH {
            return Ok(None);
        }
        self.pos += open_len;
        self.depth += 1;
        let inner = self.parse_add_sub();
        self.depth -= 1;
        let Some(value) = inner? else {
            return Ok(None);
        };
        self.skip_ws();
        if self.peek_byte() != Some(b')') {
            return Ok(None);
        }
        self.pos += 1;
        Ok(Some(value))
    }

    fn parse_add_sub(&mut self) -> Result<Option<Number>, ThemeError> {
        let Some(mut acc) = self.parse_mul_div()? else {
            return Ok(None);
        };
        loop {
            let before_ws = self.pos;
            self.skip_ws();
            let Some(op @ (b'+' | b'-')) = self.peek_byte() else {
                self.pos = before_ws;
                break;
            };
            // CSS `calc()` requires whitespace on both sides of binary `+` and `-`.
            if self.pos == before_ws {
                return Ok(None);
            }
            self.pos += 1;
            let after_op = self.pos;
            self.skip_ws();
            if self.pos == after_op {
                return Ok(None);
            }
            let Some(rhs) = self.parse_mul_div()? else {
                return Ok(None);
            };
            let next = if op == b'+' {
                acc.value + rhs.value
            } else {
                acc.value - rhs.value
            };
            if !next.is_finite() {
                return Ok(None);
            }
            acc = Number::new(next, acc.kind.same(rhs.kind));
        }
        Ok(Some(acc))
    }

    fn parse_mul_div(&mut self) -> Result<Option<Number>, ThemeError> {
        let Some(mut acc) = self.parse_primary()? else {
            return Ok(None);
        };
        loop {
            let saved = self.pos;
            self.skip_ws();
            let Some(op @ (b'*' | b'/')) = self.peek_byte() else {
                self.pos = saved;
                break;
            };
            self.pos += 1;
            let Some(rhs) = self.parse_primary()? else {
                return Ok(None);
            };
            if op == b'/' && rhs.value == 0.0 {
                return Ok(None);
            }
            let next = if op == b'*' {
                acc.value * rhs.value
            } else {
                acc.value / rhs.value
            };
            if !next.is_finite() {
                return Ok(None);
            }
            acc = Number::new(next, acc.kind.times(rhs.kind, op == b'/'));
        }
        Ok(Some(acc))
    }

    fn parse_primary(&mut self) -> Result<Option<Number>, ThemeError> {
        self.skip_ws();
        if self.starts_with_ci("calc(") {
            return self.parse_group("calc(".len());
        }
        if let Some(function) = self.comparison_function() {
            return self.parse_comparison(function);
        }
        if self.starts_with_ci("var(") {
            return self.parse_var();
        }
        if self.peek_byte() == Some(b'(') {
            return self.parse_group(1);
        }
        Ok(self.parse_signed_literal())
    }

    /// The CSS comparison function (`min(`, `max(`, `clamp(`) at the
    /// cursor, if any.
    fn comparison_function(&self) -> Option<Comparison> {
        [
            ("min(", Comparison::Min),
            ("max(", Comparison::Max),
            ("clamp(", Comparison::Clamp),
        ]
        .into_iter()
        .find_map(|(open, function)| self.starts_with_ci(open).then_some(function))
    }

    /// `min(a, ...)`, `max(a, ...)` (one argument or more) or
    /// `clamp(min, value, max)`, each argument a `calc()` sum.
    fn parse_comparison(&mut self, function: Comparison) -> Result<Option<Number>, ThemeError> {
        if self.depth >= MAX_EXPR_DEPTH {
            return Ok(None);
        }
        self.pos += function.open_len();
        self.depth += 1;
        let args = self.parse_arguments();
        self.depth -= 1;
        let Some(args) = args? else {
            return Ok(None);
        };
        let Some(kind) = args.iter().map(|a| a.kind).reduce(Kind::same) else {
            return Ok(None);
        };
        let args: Vec<f32> = args.iter().map(|a| a.value).collect();
        Ok(match (function, args.as_slice()) {
            (Comparison::Min, [first, rest @ ..]) => {
                Some(rest.iter().fold(*first, |a, b| a.min(*b)))
            }
            (Comparison::Max, [first, rest @ ..]) => {
                Some(rest.iter().fold(*first, |a, b| a.max(*b)))
            }
            // CSS: the minimum wins over the maximum when they cross.
            (Comparison::Clamp, [min, value, max]) => Some(min.max(value.min(*max))),
            _ => None,
        }
        .map(|value| Number::new(value, kind)))
    }

    /// The comma-separated `calc()` sums up to and including the closing
    /// `)`.
    fn parse_arguments(&mut self) -> Result<Option<Vec<Number>>, ThemeError> {
        let mut args = Vec::new();
        loop {
            let Some(arg) = self.parse_add_sub()? else {
                return Ok(None);
            };
            args.push(arg);
            self.skip_ws();
            match self.peek_byte() {
                Some(b',') => self.pos += 1,
                Some(b')') => {
                    self.pos += 1;
                    return Ok(Some(args));
                }
                _ => return Ok(None),
            }
        }
    }

    fn parse_var(&mut self) -> Result<Option<Number>, ThemeError> {
        self.pos += "var(".len();
        let (var, fallback, consumed) = parse_var_call(self.name, self.rest())?;
        self.pos += consumed;
        if self.vars.contains_key(var) {
            return resolve_number_inner(
                var, self.vars, self.base, self.seen, self.cache, self.depth,
            );
        }
        if let Some(value) = Number::of(self.base, var) {
            return Ok(Some(value));
        }
        if self.base.color(var).is_some() || self.base.font(var).is_some() {
            return Ok(None);
        }
        let Some(fallback) = fallback else {
            return Ok(None);
        };
        if self.depth >= MAX_EXPR_DEPTH {
            return Ok(None);
        }
        NumberParser {
            name: self.name,
            input: fallback,
            pos: 0,
            vars: self.vars,
            base: self.base,
            seen: self.seen,
            cache: self.cache,
            depth: self.depth + 1,
        }
        .parse_value()
    }

    fn parse_signed_literal(&mut self) -> Option<Number> {
        let neg = match self.peek_byte() {
            Some(b'+') => {
                self.pos += 1;
                false
            }
            Some(b'-') => {
                self.pos += 1;
                true
            }
            _ => false,
        };
        let n = self.parse_unsigned_literal()?;
        Some(if neg {
            Number::new(-n.value, n.kind)
        } else {
            n
        })
    }

    fn parse_unsigned_literal(&mut self) -> Option<Number> {
        let bytes = self.input.as_bytes();
        let start = self.pos;
        let mut i = start;
        let mut has_digits = false;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            has_digits = true;
            i += 1;
        }
        if bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
            has_digits = true;
            i += 1;
            while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
        }
        if !has_digits {
            return None;
        }
        // Only consume an exponent when followed by digits, so units starting
        // with `e` (`10em`) stay part of the unit suffix.
        if matches!(bytes.get(i), Some(b'e' | b'E')) {
            let mut exp = i + 1;
            if matches!(bytes.get(exp), Some(b'+' | b'-')) {
                exp += 1;
            }
            if bytes.get(exp).is_some_and(u8::is_ascii_digit) {
                i = exp + 1;
                while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
            }
        }
        let number: f32 = self.input[start..i].parse().ok()?;
        let unit_start = i;
        if self.input[i..].starts_with('%') {
            i += 1;
        } else {
            for (offset, c) in self.input[i..].char_indices() {
                if is_ident_char(c) {
                    i = unit_start + offset + c.len_utf8();
                } else {
                    break;
                }
            }
        }
        let unit = &self.input[unit_start..i];
        let (scale, kind) = if unit.is_empty() {
            (1.0, Kind::Unitless)
        } else if unit.eq_ignore_ascii_case("px") {
            (1.0, Kind::Length)
        } else if unit.eq_ignore_ascii_case("rem") {
            (REM, Kind::Length)
        } else {
            return None;
        };
        let value = number * scale;
        if !value.is_finite() {
            return None;
        }
        self.pos = i;
        Some(Number::new(value, kind))
    }
}

/// Whether a theme file's `name` is a font family: a `font-*` name, as
/// Tailwind 4's `--font-*` variables, but for `font-weight-*`, which are
/// numbers there (`--font-weight-medium: 500`) and here.
fn is_font_family_name(name: &str) -> bool {
    name.starts_with("font-") && !name.starts_with("font-weight-")
}

/// The CSS `font-family` stack that the platform draws with (`None` when the
/// list is empty or names only generic sans/serif system families, leaving
/// the font to the system).
fn font_family(value: &str) -> Option<&str> {
    let mut has_specific = false;
    nsh_core::for_each_font_family(value, |family| {
        if !matches!(family, FamilyName::System | FamilyName::Serif) {
            has_specific = true;
        }
    });
    has_specific.then_some(value.trim())
}

/// The tokens theme file `json` sets, and only those: an embedding app's
/// overrides of the app's theme (the platforms' `AppView`s, the iOS and
/// Android SDKs), which win over the app's tokens of the same names and
/// leave its others as they are (`Core::set_host_tokens`). The file is the
/// one [`Theme::from_json`] reads, shadcn's `cssVars`.
///
/// Laid over the app's tokens ([`Tokens::over`]), the overrides go over
/// its theme as written, and what derives from them follows, as CSS custom
/// properties cascade: the app's `ring: var(--primary)` is the overrides'
/// `primary` when they set one, a color they name (`var(--brand)`) and do
/// not set is the app's, and one they give only in `dark` keeps the app's
/// light color. Read alone, what they leave to the app is the default
/// theme's, or none when the default has no such token.
pub fn theme_overrides(json: &str) -> Result<Tokens, ThemeError> {
    let mut tokens = Tokens::default();
    for what in apply_onto(&mut tokens, &DEFAULT_TOKENS, json, Layer::Overrides)? {
        log::warn!("theme overrides: {what}, ignored");
    }
    Ok(tokens)
}

/// What a theme file is read as.
#[derive(Clone, Copy, PartialEq)]
enum Layer {
    /// A whole theme, over the default.
    Theme,
    /// An embedding app's overrides, laid over the app's tokens later: a
    /// color they name may be the app's, so one `base` does not have is
    /// not reported.
    Overrides,
}

/// Applies theme file `json` (shadcn's `cssVars`) over `tokens`.
fn apply(tokens: &mut Tokens, json: &str) -> Result<Vec<String>, ThemeError> {
    let base = tokens.clone();
    apply_onto(tokens, &base, json, Layer::Theme)
}

/// Sets the tokens of theme file `json` in `tokens`; a token it names and
/// does not set is `base`'s. Returns what it left out.
fn apply_onto(
    tokens: &mut Tokens,
    base: &Tokens,
    json: &str,
    layer: Layer,
) -> Result<Vec<String>, ThemeError> {
    let value: JsonValue =
        serde_json::from_str(json).map_err(|e| ThemeError(format!("not JSON: {e}")))?;
    let mut ignored = Vec::new();
    match value.get("cssVars") {
        Some(vars) if vars.is_object() => apply_css_vars(tokens, base, vars, layer, &mut ignored),
        Some(_) => ignored.push("cssVars: expected an object".into()),
        None => ignored.push("no shadcn `{ \"cssVars\": { ... } }`".into()),
    }
    Ok(ignored)
}

/// The keys of a theme's `syntax` group: GPUI Kit's `SyntaxColors` names
/// that NSH's highlighter colors ([`crate::syntax`]).
pub(crate) const SYNTAX_KEYS: [&str; 8] = [
    "comment",
    "keyword",
    "string",
    "number",
    "title",
    "attribute",
    "type",
    "operator",
];

/// Reads a section's `syntax` group, GPUI Kit's highlight theme
/// (`{ "keyword": { "color": "#d73a49", "font_style": "italic",
/// "font_weight": 600 } }`, each field optional), as the section's
/// values of tokens `syntax-keyword`, `syntax-keyword-italic` (1 or 0)
/// and `syntax-keyword-font-weight`, which the highlighter reads.
/// The style fields are numbers, one value for both appearances (`dark`'s
/// when both write one), as every number token is; colors are per
/// appearance.
fn syntax_vars(
    at: &str,
    group: &serde_json::Map<String, JsonValue>,
    out: &mut FxHashMap<String, String>,
    ignored: &mut Vec<String>,
) {
    use crate::syntax::{ITALIC, SYNTAX, WEIGHT};
    for (key, style) in group {
        if !SYNTAX_KEYS.contains(&key.as_str()) {
            ignored.push(format!("{at}.{key}: no such syntax key"));
            continue;
        }
        let JsonValue::Object(fields) = style else {
            if !style.is_null() {
                ignored.push(format!("{at}.{key}: expected an object"));
            }
            continue;
        };
        for (field, value) in fields {
            let token = |suffix: &str| format!("{SYNTAX}{key}{suffix}");
            match (field.as_str(), value) {
                (_, JsonValue::Null) => {}
                ("color", JsonValue::String(c)) => {
                    out.insert(token(""), c.clone());
                }
                ("font_style", JsonValue::String(v)) if v == "italic" || v == "normal" => {
                    out.insert(token(ITALIC), if v == "italic" { "1" } else { "0" }.into());
                }
                ("font_weight", JsonValue::Number(n)) => {
                    out.insert(token(WEIGHT), n.to_string());
                }
                (field, v) => ignored.push(format!("{at}.{key}.{field}: cannot read {v}")),
            }
        }
    }
}

/// Applies shadcn's `cssVars`: `theme`'s values in both appearances,
/// `light`'s in the light one (and the dark one when `dark` leaves them
/// out), `dark`'s in the dark one. Colors and numbers may name other tokens
/// (`var(--ring)`, in `color-mix()` and `calc()` too): the file's or the one
/// under it. Values of no kind a token has (shadows, letter spacing) are left
/// out, as they are of no Tailwind utility NSH draws with a token. A value
/// written as a color, `var()`, or `calc()` that cannot be read is left out,
/// and one that is no color where the other appearance has a color gives way
/// to that color; both are listed in `ignored`. A color naming others, or an
/// override's given in `dark` only, keeps how it was written
/// ([`Tokens::set_color_source`]), so it follows the tokens laid over or
/// under these, per appearance.
fn apply_css_vars(
    tokens: &mut Tokens,
    base: &Tokens,
    vars: &JsonValue,
    layer: Layer,
    ignored: &mut Vec<String>,
) {
    let mut section = |name: &str| -> FxHashMap<String, String> {
        let Some(v) = vars.get(name) else {
            return FxHashMap::default();
        };
        let JsonValue::Object(fields) = v else {
            ignored.push(format!("cssVars.{name}: expected an object"));
            return FxHashMap::default();
        };
        let mut out = FxHashMap::default();
        for (key, value) in fields {
            match value {
                JsonValue::Null => {}
                JsonValue::String(s) => {
                    out.insert(key.clone(), s.clone());
                }
                JsonValue::Number(n) => {
                    out.insert(key.clone(), n.to_string());
                }
                JsonValue::Object(group) if key == "syntax" => {
                    syntax_vars(&format!("cssVars.{name}.syntax"), group, &mut out, ignored);
                }
                v => ignored.push(format!(
                    "cssVars.{name}.{key}: expected a CSS value, got {v}"
                )),
            }
        }
        out
    };
    let (both, light, dark) = (section("theme"), section("light"), section("dark"));
    let mut light_vars = both.clone();
    light_vars.extend(light.iter().map(|(k, v)| (k.clone(), v.clone())));
    let mut dark_vars = light_vars.clone();
    dark_vars.extend(dark.iter().map(|(k, v)| (k.clone(), v.clone())));

    let mut names: Vec<&String> = light_vars.keys().chain(dark.keys()).collect();
    names.sort();
    names.dedup();
    for name in names {
        if is_font_family_name(name) {
            if let Some(family) = dark_vars.get(name).and_then(|v| font_family(v)) {
                tokens.set_font(name, family);
            }
            continue;
        }
        let light_color = resolve_color(name, &light_vars, base, false);
        let dark_color = resolve_color(name, &dark_vars, base, true);
        let (light_color, dark_color) = match (light_color, dark_color) {
            (Ok(light), Ok(dark)) => (light, dark),
            (Err(e), _) | (_, Err(e)) => {
                ignored.push(e.0);
                continue;
            }
        };
        // An override's `var()` naming a color `base` does not have may
        // name the app's: it is worked out when laid over them. Values
        // naming a non-color of `base` (a number, a font family) or `calc()`
        // are not deferred as color sources.
        let deferred = |v: &str| {
            layer == Layer::Overrides
                && find_var_open(v).is_some()
                && written_as_color_or_var(v)
                && !names_a_non_color(v, base)
        };
        let reported = |v: &str| !deferred(v);
        let mut is_number = false;
        match (light_color, dark_color) {
            (Some(l), Some(d)) => tokens.set_color(name, AdaptiveColor { light: l, dark: d }),
            (Some(c), None) | (None, Some(c)) => {
                // Set in one appearance only, the color is both's; given in
                // the other too, that value is no color.
                let (other, vars) = match light_color {
                    Some(_) => ("dark", &dark_vars),
                    None => ("light", &light_vars),
                };
                if let Some(v) = vars.get(name).filter(|v| reported(v)) {
                    ignored.push(format!(
                        "`{name}`: {v} is no color in the {other} appearance"
                    ));
                }
                tokens.set_color(name, c.into());
            }
            (None, None) => {
                let light_raw = light_vars.get(name).map(String::as_str);
                let dark_raw = dark_vars.get(name).map(String::as_str);
                let dark_num = resolve_number(name, &dark_vars, base);
                let light_num = if dark.is_empty() {
                    dark_num.clone()
                } else {
                    match light_raw {
                        Some(_) => resolve_number(name, &light_vars, base),
                        None => Ok(None),
                    }
                };
                let (light_num, dark_num) = match (light_num, dark_num) {
                    (Ok(l), Ok(d)) => (l, d),
                    (Err(e), _) | (_, Err(e)) => {
                        ignored.push(e.0);
                        continue;
                    }
                };
                if let Some(n) = dark_num.or(light_num) {
                    tokens.set_number(name, n.value);
                    // Unitless where a length or a factor may go (a
                    // `text-<step>--line-height`) is a factor; a kind the
                    // parts leave unknown stays a length.
                    if n.kind == Kind::Unitless {
                        tokens.mark_unitless(name);
                    }
                    is_number = true;
                }
                let mut last_reported: Option<&str> = None;
                for (appearance, raw, resolved) in [
                    ("light", light_raw, light_num),
                    ("dark", dark_raw, dark_num),
                ] {
                    if resolved.is_some() {
                        continue;
                    }
                    let Some(v) = raw else { continue };
                    if last_reported == Some(v) {
                        continue;
                    }
                    last_reported = Some(v);
                    if !reported(v) {
                        continue;
                    }
                    if let Some(reason) = unreadable_reason(v) {
                        if light_raw == dark_raw && light_num.is_some() != dark_num.is_some() {
                            ignored.push(format!(
                                "`{name}`: {v} {reason} in the {appearance} appearance"
                            ));
                        } else {
                            ignored.push(format!("`{name}`: {v} {reason}"));
                        }
                    }
                }
            }
        }
        let (light_value, dark_value) = (light_vars.get(name), dark_vars.get(name));
        let given = [light_value, dark_value].into_iter().flatten();
        let mut derived =
            given.filter(|v| find_var_open(v).is_some() && written_as_color_or_var(v));
        let colored = light_color.is_some() || dark_color.is_some();
        // Given in `dark` only, an override's light color is the app's.
        let dark_only = layer == Layer::Overrides && light_value.is_none() && colored;
        if (!is_number && derived.any(|v| colored || deferred(v))) || dark_only {
            // Not written in `light`: an override leaves it to the tokens
            // it is laid over; a whole theme has what is under it now (the
            // default's), which stays its own over others' tokens.
            let light_value = match (light_value, layer) {
                (Some(value), _) => Some(value.clone()),
                (None, Layer::Overrides) => None,
                (None, Layer::Theme) => tokens
                    .color(name)
                    .map(|c| format!("#{:08x}", Color::from(c.light).0)),
            };
            tokens.set_color_source(name, light_value.as_deref(), dark_value.map(String::as_str));
        }
    }
}

/// Whether CSS value `value` names a token of `base` that is no color (a
/// number, a font family).
fn names_a_non_color(value: &str, base: &Tokens) -> bool {
    let mut rest = value;
    while let Some(start) = find_var_open(rest) {
        let after_open = &rest[start + "var(".len()..];
        let Ok((var, _, consumed)) = parse_var_call("", after_open) else {
            return false;
        };
        if base.color(var).is_none() && base.get(var).is_some() {
            return true;
        }
        rest = &after_open[consumed..];
    }
    false
}

/// The color `name` is in `vars` (of one appearance), with the colors it
/// names (`var(--x)`, `var(--x, fallback)`) resolved: the file's, else
/// `base`'s. `None` when it is no color. A name that names itself is an
/// error.
fn resolve_color(
    name: &str,
    vars: &FxHashMap<String, String>,
    base: &Tokens,
    dark: bool,
) -> Result<Option<Hsla>, ThemeError> {
    let mut seen = FxHashSet::default();
    let mut cache = FxHashMap::default();
    let mut resolver = ColorResolver {
        vars,
        base,
        dark,
        seen: &mut seen,
        cache: &mut cache,
    };
    resolver
        .resolve(name, 0)
        .map_err(|e| qualify_error(name, e))
}

struct ColorResolver<'a> {
    vars: &'a FxHashMap<String, String>,
    base: &'a Tokens,
    dark: bool,
    seen: &'a mut FxHashSet<String>,
    cache: &'a mut FxHashMap<String, Hsla>,
}

impl ColorResolver<'_> {
    fn resolve(&mut self, name: &str, depth: usize) -> Result<Option<Hsla>, ThemeError> {
        if let Some(&cached) = self.cache.get(name) {
            return Ok(Some(cached));
        }
        let Some(value) = self.vars.get(name) else {
            return Ok(self
                .base
                .color(name)
                .map(|c| if self.dark { c.dark } else { c.light }));
        };
        if is_font_family_name(name)
            || value
                .trim_start()
                .get(..5)
                .is_some_and(|s| s.eq_ignore_ascii_case("calc("))
        {
            return Ok(None);
        }
        if !self.seen.insert(name.to_owned()) {
            return Err(ThemeError(format!("`{name}` names itself")));
        }
        if depth >= MAX_EXPR_DEPTH {
            self.seen.remove(name);
            return Ok(None);
        }
        let expanded = self.expand(name, value, depth + 1);
        self.seen.remove(name);
        let Some(text) = expanded? else {
            return Ok(None);
        };
        let resolved = color(&text);
        if depth > 0
            && let Some(c) = resolved
        {
            self.cache.insert(name.to_owned(), c);
        }
        Ok(resolved)
    }

    /// Expands `var(--x[, fallback])` references in `text`, including nested
    /// `var()` calls inside fallbacks.
    fn expand(
        &mut self,
        current: &str,
        text: &str,
        depth: usize,
    ) -> Result<Option<String>, ThemeError> {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(start) = find_var_open(rest) {
            out.push_str(&rest[..start]);
            let after_open = &rest[start + "var(".len()..];
            let (var, fallback, consumed) = parse_var_call(current, after_open)?;
            match self.resolve(var, depth)? {
                Some(c) => out.push_str(&format!("#{:08x}", Color::from(c).0)),
                None => {
                    // Only use the fallback when `var` is undefined in both the
                    // file and `base`, matching `NumberParser::parse_var`.
                    let defined = self.vars.contains_key(var)
                        || self.base.number(var).is_some()
                        || self.base.font(var).is_some();
                    match fallback {
                        Some(f) if !defined => {
                            if depth >= MAX_EXPR_DEPTH {
                                return Ok(None);
                            }
                            let Some(expanded) = self.expand(current, f, depth + 1)? else {
                                return Ok(None);
                            };
                            out.push_str(&expanded);
                        }
                        _ => return Ok(None),
                    }
                }
            }
            rest = &after_open[consumed..];
        }
        out.push_str(rest);
        Ok(Some(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(c: Hsla) -> u32 {
        Color::from(c).0 >> 8
    }

    /// shadcn's names, every one: the default theme has these and no
    /// other.
    const SHADCN: &[&str] = &[
        "background",
        "foreground",
        "card",
        "card-foreground",
        "popover",
        "popover-foreground",
        "primary",
        "primary-foreground",
        "secondary",
        "secondary-foreground",
        "muted",
        "muted-foreground",
        "accent",
        "accent-foreground",
        "destructive",
        "border",
        "input",
        "ring",
        "chart-1",
        "chart-2",
        "chart-3",
        "chart-4",
        "chart-5",
        "sidebar",
        "sidebar-foreground",
        "sidebar-primary",
        "sidebar-primary-foreground",
        "sidebar-accent",
        "sidebar-accent-foreground",
        "sidebar-border",
        "sidebar-ring",
    ];

    #[test]
    fn the_default_theme_is_shadcns_neutral() {
        let theme = Theme::default();
        let mut colors: Vec<&str> = theme.tokens().colors().map(|(k, _)| k).collect();
        colors.sort_unstable();
        let mut expected = SHADCN.to_vec();
        expected.sort_unstable();
        assert_eq!(colors, expected);
        let numbers: Vec<_> = theme.tokens().numbers().collect();
        assert_eq!(numbers, [("radius", 10.0)]);
        assert_eq!(theme.tokens().fonts().count(), 0);
        // oklch(0.205 0 0) / oklch(0.922 0 0).
        assert_eq!(hex(theme.primary.light), 0x171717);
        assert_eq!(hex(theme.primary.dark), 0xe5e5e5);
        assert_eq!(theme.radius, px(10.0));
        // oklch(1 0 0 / 10%).
        assert!((theme.border.dark.a - 0.1).abs() < 0.01);
        // Tokens without them read the defaults.
        assert_eq!(Theme::of(Arc::default()).ring, theme.ring);
        assert_eq!(theme.font_sans, None);
    }

    #[test]
    fn css_vars_go_over_the_default() {
        let theme = Theme::from_json(
            r##"{ "cssVars": {
                "theme": { "font-sans": "Inter, sans-serif", "font-mono": "'JetBrains Mono', monospace",
                           "radius-card": "14px", "shadow-sm": "0 1px 2px #0000" },
                "light": { "primary": "#7c3aed", "surface": "#ffffff", "up": "#138a5a",
                           "up-subtle": "color-mix(in srgb, var(--up) 50%, transparent)",
                           "sidebar-ring": "var(--primary)", "radius": "0.5rem" },
                "dark": { "surface": "#18191c" }
            } }"##,
        )
        .unwrap();
        assert_eq!(hex(theme.primary.light), 0x7c3aed);
        // Only light: both.
        assert_eq!(hex(theme.primary.dark), 0x7c3aed);
        let surface = theme.color("surface").unwrap();
        assert_eq!(
            (hex(surface.light), hex(surface.dark)),
            (0xffffff, 0x18191c)
        );
        assert_eq!(hex(theme.sidebar_ring.light), 0x7c3aed);
        assert_eq!(theme.radius, px(8.0));
        assert_eq!(theme.number("radius-card"), Some(14.0));
        assert_eq!(theme.font_sans.as_deref(), Some("Inter, sans-serif"));
        assert_eq!(
            theme.font_mono.as_deref(),
            Some("'JetBrains Mono', monospace")
        );
        // Of no kind a token has.
        assert_eq!(theme.tokens().get("shadow-sm"), None);
        // Keys left out keep the default.
        assert_eq!(theme.muted, Theme::default().muted);
        assert!(Theme::from_json("not json").is_err());
    }

    #[test]
    fn what_it_cannot_read_is_left_out() {
        let (theme, mut ignored) = Theme::from_json_lenient(
            r##"{ "cssVars": {
                "theme": { "radius": "0.5rem" },
                "light": { "a": "var(--b)", "b": "var(--a)", "primary": "#e11d48", "odd": [1] },
                "dark": "nope"
            } }"##,
        )
        .unwrap();
        assert_eq!(hex(theme.primary.light), 0xe11d48);
        assert_eq!(theme.color("a"), None);
        ignored.sort();
        assert_eq!(
            ignored,
            [
                "`a` names itself",
                "`b` names itself",
                "cssVars.dark: expected an object",
                "cssVars.light.odd: expected a CSS value, got [1]",
            ]
        );
        // Another form of theme (a newer NSH's): the default's tokens.
        let (theme, ignored) = Theme::from_json_lenient(r#"{ "colors": {} }"#).unwrap();
        assert_eq!(theme, Theme::default());
        assert_eq!(ignored.len(), 1);
    }

    #[test]
    fn a_non_object_css_vars_is_listed() {
        for vars in ["null", "[]", "true", "12", r#""light""#] {
            let json = format!(r#"{{ "cssVars": {vars} }}"#);
            let (_, ignored) = Theme::from_json_lenient(&json).unwrap();
            assert_eq!(ignored, ["cssVars: expected an object"], "{json}");
        }
        let (_, ignored) = Theme::from_json_lenient(r#"{ "cssVars": {} }"#).unwrap();
        assert!(ignored.is_empty());
    }

    #[test]
    fn an_unclosed_color_function_is_listed() {
        for value in [
            "rgb(255 0 0",
            "oklch(0.7 0.1",
            "color-mix(in srgb, rgb(255 0 0), #fff",
        ] {
            let json = format!(r#"{{ "cssVars": {{ "light": {{ "brand": "{value}" }} }} }}"#);
            let (_, ignored) = Theme::from_json_lenient(&json).unwrap();
            assert_eq!(ignored, [format!("`brand`: {value} is no color")]);
        }
        let (_, ignored) = Theme::from_json_lenient(
            r#"{ "cssVars": { "theme": { "shadow-sm": "rgb(0 0 0 / 0.1) 0px 1px 2px" } } }"#,
        )
        .unwrap();
        assert!(ignored.is_empty());
    }

    #[test]
    fn an_identifier_attached_to_a_color_function_is_listed() {
        for value in [
            "rgb(255 0 0)garbage",
            "RGB(255 0 0)garbage",
            "oklch(0.7 0.1 30)junk",
            "color-mix(in srgb, rgb(255 0 0), #fff)garbage",
            "rgb(255 0 0)inset-x 0 1px",
            "rgb(255 0 0)inset2 0 1px",
            "rgb(255 0 0)_junk",
            "rgb(255 0 0)--junk",
        ] {
            let json = format!(r#"{{ "cssVars": {{ "light": {{ "brand": "{value}" }} }} }}"#);
            let (theme, ignored) = Theme::from_json_lenient(&json).unwrap();
            assert_eq!(ignored, [format!("`brand`: {value} is no color")]);
            assert_eq!(theme.color("brand"), None);
        }
    }

    #[test]
    fn shadows_after_a_color_function_keep_their_import_behavior() {
        for value in [
            "rgb(0 0 0 / 0.1) 0px 1px 2px",
            "rgb(0 0 0 / 0.1)0px 1px 2px",
            "rgb(0 0 0 / 0.1)-1px 1px 2px",
            "rgb(0 0 0 / 0.1)0 .1em .2em",
            "rgb(0 0 0 / 0.1)inset 0 1px",
            "rgb(0 0 0 / 0.1)INSET 0 1px",
            "rgb(0 0 0 / 0.1)i\\6e set 0 1px",
            "rgb(0 0 0 / 0.1)var(--shadow-x) 1px",
            "rgb(0 0 0 / 0.1)calc(1px + 1em) 2px",
            "rgb(0 0 0 / 0.1)0 1px 2px, inset 0 1px 1px #000",
        ] {
            let json = serde_json::json!({"cssVars": {"light": {"shadow-sm": value}}}).to_string();
            let (theme, ignored) = Theme::from_json_lenient(&json).unwrap();
            assert!(ignored.is_empty(), "{value}: {ignored:?}");
            assert_eq!(theme.tokens().get("shadow-sm"), None);
        }
    }

    #[test]
    fn a_dark_length_does_not_hide_an_unreadable_light_color() {
        let (theme, ignored) = Theme::from_json_lenient(
            r##"{ "cssVars": { "light": { "brand": "#zz" }, "dark": { "brand": "12px" } } }"##,
        )
        .unwrap();
        assert_eq!(ignored, ["`brand`: #zz is no color"]);
        assert_eq!(theme.number("brand"), Some(12.0));
    }

    #[test]
    fn a_color_that_is_none_is_listed() {
        let (theme, mut ignored) = Theme::from_json_lenient(
            r##"{ "cssVars": {
                "theme": { "shadow-sm": "0 1px 2px #0000", "letter-spacing": "0em" },
                "light": { "brand": "#e11d48", "edge": "#zzz", "glow": "lab(50% 40 59)",
                           "ink": "var(--nothing)", "accent": "#7c3aed" },
                "dark": { "brand": "#12", "accent": "oklch(0.7 0.1" }
            } }"##,
        )
        .unwrap();
        ignored.sort();
        assert_eq!(
            ignored,
            [
                "`accent`: oklch(0.7 0.1 is no color in the dark appearance",
                "`brand`: #12 is no color in the dark appearance",
                "`edge`: #zzz is no color",
                "`glow`: lab(50% 40 59) is no color",
                "`ink`: var(--nothing) is no color or number",
            ]
        );
        // As before: a color given in one appearance only is both's, and
        // what is none of a token's kinds is left out.
        let brand = theme.color("brand").unwrap();
        assert_eq!((hex(brand.light), hex(brand.dark)), (0xe11d48, 0xe11d48));
        assert_eq!(theme.color("edge"), None);
        assert_eq!(theme.tokens().get("shadow-sm"), None);
        // A file read whole lists nothing.
        let (_, ignored) = read_tokens(Some(DEFAULT_THEME)).unwrap();
        assert!(ignored.is_empty(), "{ignored:?}");
    }

    #[test]
    fn a_var_falls_back() {
        let theme = Theme::from_json(
            r##"{ "cssVars": { "light": { "edge": "var(--nothing, #ff0000)", "line": "var(--border)" } } }"##,
        )
        .unwrap();
        assert_eq!(hex(theme.color("edge").unwrap().light), 0xff0000);
        // The default's, in each appearance.
        assert_eq!(theme.color("line").unwrap(), Theme::default().border);
    }

    #[test]
    fn overrides_are_the_tokens_the_file_sets() {
        let tokens = theme_overrides(
            r##"{ "cssVars": {
                "theme": { "radius": "0.75rem" },
                "light": { "primary": "#e11d48", "ring": "var(--primary)", "focus": "var(--border)" },
                "dark": { "primary": "#fb7185" }
            } }"##,
        )
        .unwrap();
        let primary = tokens.color("primary").unwrap();
        assert_eq!(
            (hex(primary.light), hex(primary.dark)),
            (0xe11d48, 0xfb7185)
        );
        // The file's own, per appearance.
        assert_eq!(tokens.color("ring").unwrap(), primary);
        // One it does not set: the default's.
        assert_eq!(tokens.color("focus").unwrap(), Theme::default().border);
        assert_eq!(tokens.number("radius"), Some(12.0));
        // Nothing else: the app's tokens stay.
        assert_eq!(tokens.colors().count(), 3);
        assert_eq!(tokens.color("background"), None);
        assert_eq!(theme_overrides("{}").unwrap().colors().count(), 0);
        assert!(theme_overrides("not json").is_err());
    }

    #[test]
    fn number_tokens_resolve_var_and_calc() {
        let mut map = serde_json::Map::from_iter([
            ("radius".into(), "0.5rem".into()),
            ("zero-radius".into(), "0".into()),
            ("json-num".into(), 8.into()),
        ]);
        let cases = [
            ("radius-card", "var(--radius)", 8.0),
            ("radius-popover", "calc(var(--radius) + 4px)", 12.0),
            ("radius-sm", "calc(var(--radius) - 4px)", 4.0),
            ("radius-md", "calc(var(--radius) - 2px)", 6.0),
            ("radius-xl", "calc(var(--radius) * 1.5)", 12.0),
            ("radius-half", "calc(var(--radius) / 2)", 4.0),
            ("tight-mul", "calc(var(--radius)*1.5)", 12.0),
            ("tight-div", "calc(var(--radius)/2)", 4.0),
            ("chained", "var(--radius-popover)", 12.0),
            ("repeated", "calc(var(--radius) + var(--radius))", 16.0),
            ("mixed", "calc(.5rem + +4px)", 12.0),
            ("precedence", "calc(2px + 4px * 3)", 14.0),
            ("left-assoc", "calc(10px - 4px - 2px)", 4.0),
            ("div-assoc", "calc(24px / 6 / 2)", 2.0),
            ("parens", "calc((var(--radius) + 4px) / 2)", 6.0),
            ("nested-calc", "calc(calc(var(--radius) + 2px) * 2)", 20.0),
            ("neg-mul", "calc(var(--radius) * -1)", -8.0),
            ("sub-from-zero", "calc(0px - var(--radius))", -8.0),
            ("sub-neg", "calc(var(--radius) - -4px)", 12.0),
            ("ratio", "calc(14px / 7px)", 2.0),
            ("unitless-math", "calc(1.5 * 2 + 0.5)", 3.5),
            ("upper", "CALC(VAR(--radius) + 4PX)", 12.0),
            ("sci", "1e1px", 10.0),
            ("neg-lit", "-4px", -4.0),
            ("pos-lit", "+4px", 4.0),
            ("from-zero-radius", "calc(var(--zero-radius) + 4px)", 4.0),
            ("from-json-num", "calc(var(--json-num) + 4px)", 12.0),
        ];
        for (name, expr, _) in cases {
            map.insert(name.into(), expr.into());
        }
        let json = serde_json::json!({ "cssVars": { "theme": map } }).to_string();
        let (theme, ignored) = Theme::from_json_lenient(&json).unwrap();
        assert!(ignored.is_empty(), "{ignored:?}");
        assert_eq!(theme.radius, px(8.0));
        for (name, _, expected) in cases {
            assert_eq!(theme.number(name), Some(expected), "{name}");
        }
    }

    /// A number written with a length unit is a length, one written
    /// without is unitless, and `calc()` / `var()` results have the kind
    /// CSS's typed arithmetic gives them; mixed kinds stay lengths.
    #[test]
    fn number_tokens_know_whether_they_are_lengths() {
        let (theme, ignored) = Theme::from_json_lenient(
            r##"{ "cssVars": { "theme": {
                "px": "20px",
                "rem": "1.25rem",
                "bare": "1.4286",
                "json": 2,
                "ratio-calc": "calc(1.25 / 0.875)",
                "length-calc": "calc(var(--radius) + 4px)",
                "scaled": "calc(var(--px) * 1.5)",
                "divided": "calc(var(--px) / 2)",
                "length-ratio": "calc(14px / 7px)",
                "bare-var": "var(--bare)",
                "bare-fallback": "var(--missing, 1.5)",
                "length-fallback": "var(--missing, 12px)",
                "bare-min": "min(1.2, var(--bare))",
                "mixed-sum": "calc(4px + 1)",
                "mixed-min": "min(4px, 1)",
                "number-over-length": "calc(2 / 4px)",
                "length-times-length": "calc(2px * 2px)"
            } } }"##,
        )
        .unwrap();
        assert!(ignored.is_empty(), "{ignored:?}");
        let tokens = theme.tokens();
        for name in [
            "bare",
            "json",
            "ratio-calc",
            "length-ratio",
            "bare-var",
            "bare-fallback",
            "bare-min",
        ] {
            assert!(tokens.is_unitless(name), "{name}");
        }
        for name in [
            "radius",
            "px",
            "rem",
            "length-calc",
            "scaled",
            "divided",
            "length-fallback",
            "mixed-sum",
            "mixed-min",
            "number-over-length",
            "length-times-length",
        ] {
            assert!(!tokens.is_unitless(name), "{name}");
        }
        assert_eq!(theme.number("rem"), Some(20.0));
        assert_eq!(theme.number("ratio-calc"), Some(1.25 / 0.875));

        // A `var()` naming the tokens under the file has their kind; a Rust
        // host's `set_number` is a length.
        let mut base = Tokens::default();
        base.set_number("leading", 1.5);
        base.mark_unitless("leading");
        base.set_number("size", 16.0);
        let mut out = Tokens::default();
        let ignored = apply_onto(
            &mut out,
            &base,
            r#"{ "cssVars": { "theme": {
                "from-unitless": "calc(var(--leading) * 1.2)",
                "from-length": "calc(var(--size) * 1.25)"
            } } }"#,
            Layer::Theme,
        )
        .unwrap();
        assert!(ignored.is_empty(), "{ignored:?}");
        assert!(out.is_unitless("from-unitless"));
        assert!(!out.is_unitless("from-length"));
        // Overrides keep their kinds laid over the app's tokens.
        let overrides =
            theme_overrides(r#"{ "cssVars": { "theme": { "px": "1.5", "bare": "24px" } } }"#)
                .unwrap();
        let tokens = overrides.over(theme.tokens());
        assert!(tokens.is_unitless("px"));
        assert!(!tokens.is_unitless("bare"));
    }

    /// CSS's comparison functions, standalone or in `calc()`, over sums and
    /// `var()`s: a theme derives a radius that stops at zero.
    #[test]
    fn number_tokens_resolve_min_max_and_clamp() {
        let mut map = serde_json::Map::from_iter([("radius".into(), "0.5rem".into())]);
        let cases = [
            ("radius-xs", "calc(max(var(--radius) - 12px, 0px))", 0.0),
            ("standalone-min", "min(var(--radius), 6px)", 6.0),
            ("standalone-max", "MAX(2px, var(--radius), 4px)", 8.0),
            ("one-argument", "min(3px)", 3.0),
            ("in-a-sum", "calc(min(4px, 10px) + max(1px, 2px) * 2)", 8.0),
            ("nested", "max(min(1 - (1 - 0.97) / 0.3, 1), 0.8)", 0.9),
            ("clamp-inside", "clamp(4px, var(--radius), 12px)", 8.0),
            ("clamp-low", "clamp(10px, var(--radius), 12px)", 10.0),
            ("clamp-high", "clamp(1px, var(--radius), 6px)", 6.0),
            // The minimum wins when the bounds cross, as in CSS.
            ("clamp-crossed", "clamp(10px, 8px, 4px)", 10.0),
            ("from-a-token", "calc(var(--radius-xs) + 2px)", 2.0),
        ];
        for (name, expr, _) in cases {
            map.insert(name.into(), expr.into());
        }
        let json = serde_json::json!({ "cssVars": { "theme": map } }).to_string();
        let (theme, ignored) = Theme::from_json_lenient(&json).unwrap();
        assert!(ignored.is_empty(), "{ignored:?}");
        for (name, _, expected) in cases {
            let n = theme.number(name).unwrap_or_else(|| panic!("no `{name}`"));
            assert!((n - expected).abs() < 1e-5, "{name}: {n}, not {expected}");
        }
    }

    #[test]
    fn number_var_uses_base_and_fallbacks() {
        let (theme, ignored) = Theme::from_json_lenient(
            r##"{ "cssVars": { "theme": {
                "from-base": "var(--radius)",
                "base-sub": "calc(var(--radius) - 4px)",
                "base-mul-add": "calc(var(--radius) * 1.5 + 2px)",
                "base-div-sub": "calc(var(--radius) / 2 - 1px)",
                "base-div-by-var": "calc(20px / var(--radius))",
                "fb-lit": "var(--missing, 12px)",
                "fb-var": "var(--missing, var(--radius))",
                "fb-calc": "var(--missing, calc(var(--radius) + 2px))",
                "fb-font-missing": "var(--font-size, 14px)",
                "fb-color-var": "var(--missing, var(--primary))",
                "fb-color-nested": "var(--missing, var(--also-missing, #ff0000))",
                "num-over-color-fb": "var(--radius, #ff0000)",
                "upper-color": "VAR(--primary)",
                "upper-color-fb": "VAR(--missing, #ff0000)"
            } } }"##,
        )
        .unwrap();
        assert!(ignored.is_empty(), "{ignored:?}");
        // Default radius is 0.625rem = 10 pt.
        for (name, expected) in [
            ("from-base", 10.0),
            ("base-sub", 6.0),
            ("base-mul-add", 17.0),
            ("base-div-sub", 4.0),
            ("base-div-by-var", 2.0),
            ("fb-lit", 12.0),
            ("fb-var", 10.0),
            ("fb-calc", 12.0),
            ("fb-font-missing", 14.0),
            ("num-over-color-fb", 10.0),
        ] {
            assert_eq!(theme.number(name), Some(expected), "{name}");
        }
        assert_eq!(theme.color("num-over-color-fb"), None);
        assert_eq!(theme.color("fb-color-var"), Some(Theme::default().primary));
        assert_eq!(hex(theme.color("fb-color-nested").unwrap().light), 0xff0000);
        assert_eq!(theme.color("upper-color"), Some(Theme::default().primary));
        assert_eq!(hex(theme.color("upper-color-fb").unwrap().light), 0xff0000);

        // Numeric `font-*` tokens already present in `base` remain readable.
        let mut base = Tokens::default();
        base.set_number("font-size", 16.0);
        let mut out = Tokens::default();
        let ignored = apply_onto(
            &mut out,
            &base,
            r#"{ "cssVars": { "theme": { "text-lg": "calc(var(--font-size) + 2px)" } } }"#,
            Layer::Theme,
        )
        .unwrap();
        assert!(ignored.is_empty(), "{ignored:?}");
        assert_eq!(out.number("text-lg"), Some(18.0));

        let overrides = theme_overrides(
            r##"{ "cssVars": { "theme": { "radius-sm": "calc(var(--radius) - 4px)" } } }"##,
        )
        .unwrap();
        assert_eq!(overrides.number("radius-sm"), Some(6.0));

        // Defined non-color/non-number tokens never trigger a fallback, and
        // `font-*` keys defined in the file are font tokens, not colors or numbers.
        let (theme, mut ignored) = Theme::from_json_lenient(
            r##"{ "cssVars": { "theme": {
                "font-sans": "Inter, sans-serif",
                "font-size": "12px",
                "font-color": "#ff0000",
                "letter-spacing": "0em",
                "shadow-sm": "0 1px 2px #0000",
                "bad": "calc(100% - 4px)",
                "from-font": "var(--font-sans, #ff0000)",
                "from-font-num": "var(--font-size)",
                "from-font-color": "var(--font-color)",
                "from-tracking": "var(--letter-spacing, #ff0000)",
                "from-shadow": "var(--shadow-sm, #ff0000)",
                "from-bad": "var(--bad, #ff0000)"
            } } }"##,
        )
        .unwrap();
        for key in [
            "from-font",
            "from-font-num",
            "from-font-color",
            "from-tracking",
            "from-shadow",
            "from-bad",
        ] {
            assert_eq!(theme.color(key), None, "{key}");
            assert_eq!(theme.number(key), None, "{key}");
        }
        ignored.sort();
        assert_eq!(
            ignored,
            [
                "`bad`: calc(100% - 4px) is no number",
                "`from-bad`: var(--bad, #ff0000) is no color or number",
                "`from-font-color`: var(--font-color) is no color or number",
                "`from-font-num`: var(--font-size) is no color or number",
                "`from-font`: var(--font-sans, #ff0000) is no color or number",
                "`from-shadow`: var(--shadow-sm, #ff0000) is no color or number",
                "`from-tracking`: var(--letter-spacing, #ff0000) is no color or number",
            ]
        );
    }

    /// `font-weight-*` are numbers, as Tailwind 4's `--font-weight-*` are,
    /// which `var()` and `calc()` name; the other `font-*` stay families.
    #[test]
    fn font_weights_are_numbers() {
        let (theme, ignored) = Theme::from_json_lenient(
            r##"{ "cssVars": { "theme": {
                "font-sans": "Inter, sans-serif",
                "font-weight-medium": "500",
                "font-weight-strong": "calc(var(--font-weight-medium) + 100)",
                "label-font-weight": "var(--font-weight-medium)"
            } } }"##,
        )
        .unwrap();
        assert!(ignored.is_empty(), "{ignored:?}");
        assert_eq!(theme.number("font-weight-medium"), Some(500.0));
        assert_eq!(theme.number("font-weight-strong"), Some(600.0));
        assert_eq!(theme.number("label-font-weight"), Some(500.0));
        assert_eq!(theme.font("font-weight-medium"), None);
        assert_eq!(
            theme.font("font-sans").as_deref(),
            Some("Inter, sans-serif")
        );
    }

    #[test]
    fn font_tokens_preserve_fallback_stacks_and_ignore_generic_only() {
        let (theme, ignored) = Theme::from_json_lenient(
            r##"{ "cssVars": { "theme": {
                "font-sans": "Segoe UI, Microsoft YaHei UI, sans-serif",
                "font-mono": "'JetBrains Mono', Menlo, monospace",
                "font-cjk": "Inter, PingFang SC, sans-serif",
                "font-quoted-comma": "'ACME, Inc', serif",
                "font-escaped": "\"A\\\"B\", sans-serif",
                "font-system-cjk": "system-ui, 'Noto Sans SC', sans-serif",
                "font-quoted-generic": "'serif'",
                "font-trimmed": "  Inter  ",
                "font-mono-generic": "monospace",
                "font-ui-mono": "ui-monospace, monospace",
                "font-rounded": "ui-rounded",
                "font-empty": "",
                "font-commas": " , ",
                "font-generic-sans": "sans-serif",
                "font-generic-system": "system-ui",
                "font-generic-ui-sans": "ui-sans-serif",
                "font-generic-apple": "-apple-system",
                "font-generic-blink": "BlinkMacSystemFont",
                "font-generic-serif": "serif",
                "font-generic-ui-serif": "ui-serif",
                "font-generic-stack": "ui-sans-serif, system-ui, -apple-system, BlinkMacSystemFont, sans-serif",
                "font-generic-serif-stack": "ui-serif, serif"
            } } }"##,
        )
        .unwrap();
        assert!(ignored.is_empty(), "{ignored:?}");

        assert_eq!(
            theme.font_sans.as_deref(),
            Some("Segoe UI, Microsoft YaHei UI, sans-serif")
        );
        assert_eq!(
            theme.font_mono.as_deref(),
            Some("'JetBrains Mono', Menlo, monospace")
        );
        for (token, expected) in [
            ("font-cjk", "Inter, PingFang SC, sans-serif"),
            ("font-quoted-comma", "'ACME, Inc', serif"),
            ("font-escaped", "\"A\\\"B\", sans-serif"),
            ("font-system-cjk", "system-ui, 'Noto Sans SC', sans-serif"),
            ("font-quoted-generic", "'serif'"),
            ("font-trimmed", "Inter"),
            ("font-mono-generic", "monospace"),
            ("font-ui-mono", "ui-monospace, monospace"),
            ("font-rounded", "ui-rounded"),
        ] {
            assert_eq!(theme.font(token).as_deref(), Some(expected), "{token}");
        }

        for token in [
            "font-empty",
            "font-commas",
            "font-generic-sans",
            "font-generic-system",
            "font-generic-ui-sans",
            "font-generic-apple",
            "font-generic-blink",
            "font-generic-serif",
            "font-generic-ui-serif",
            "font-generic-stack",
            "font-generic-serif-stack",
        ] {
            assert_eq!(theme.font(token), None, "{token}");
        }

        // Quoted comma and escaped quotes parse intact when backends read the preserved stack.
        let quoted = theme.font("font-quoted-comma").unwrap();
        let parsed: Vec<_> = nsh_core::font_families(&quoted).collect();
        assert_eq!(parsed, [FamilyName::Named("ACME, Inc"), FamilyName::Serif]);
        let mut escaped = Vec::new();
        nsh_core::for_each_font_family(theme.font("font-escaped").as_deref().unwrap(), |f| {
            escaped.push(format!("{f:?}"));
        });
        assert_eq!(escaped, [r#"Named("A\"B")"#, "System"]);

        // Generic-only `font-sans` leaves `Theme::font_sans` as `None` (system UI font).
        let generic = Theme::from_json(
            r#"{ "cssVars": { "theme": {
                "font-sans": "system-ui, -apple-system, sans-serif",
                "font-mono": "monospace"
            } } }"#,
        )
        .unwrap();
        assert_eq!(generic.font_sans, None);
        assert_eq!(generic.font_mono.as_deref(), Some("monospace"));

        // Host overrides preserve fallback stacks too.
        let overrides = theme_overrides(
            r#"{ "cssVars": { "theme": {
                "font-sans": "Inter, 'Noto Sans SC', sans-serif",
                "font-mono": "'Fira Code', monospace"
            } } }"#,
        )
        .unwrap();
        assert_eq!(
            overrides.font("font-sans").map(|f| &**f),
            Some("Inter, 'Noto Sans SC', sans-serif")
        );
        assert_eq!(
            overrides.font("font-mono").map(|f| &**f),
            Some("'Fira Code', monospace")
        );
    }

    #[test]
    fn number_and_color_var_cycles_and_dag_memoization() {
        let (theme, mut ignored) = Theme::from_json_lenient(
            r##"{ "cssVars": { "theme": {
                "base": "8px",
                "radius": "calc(var(--radius) + 4px)",
                "a": "calc(var(--b) + 4px)",
                "b": "calc(var(--a) + 4px)",
                "c": "var(--missing, var(--c))",
                "self-num": "calc(var(--base) + var(--self-num))",
                "nx": "calc(var(--base) + var(--ny))",
                "ny": "calc(var(--base) + var(--nx))",
                "fb-num": "var(--missing, calc(var(--base) + var(--fb-num)))",
                "second-op": "calc(var(--base) + var(--a))"
            } } }"##,
        )
        .unwrap();
        assert_eq!(theme.number("base"), Some(8.0));
        for key in ["a", "b", "c", "self-num", "nx", "ny", "fb-num", "second-op"] {
            assert_eq!(theme.number(key), None, "{key}");
        }
        // Self-referencing `radius` keeps the default theme's radius.
        assert_eq!(theme.radius, Theme::default().radius);
        ignored.sort();
        assert_eq!(
            ignored,
            [
                "`a` names itself",
                "`b` names itself",
                "`c` names itself",
                "`fb-num` names itself",
                "`nx` names itself",
                "`ny` names itself",
                "`radius` names itself",
                "`second-op`: `a` names itself",
                "`self-num` names itself",
            ]
        );

        // Shared 24-level DAGs evaluate in linear time for numbers, colors,
        // and `calc()` expressions over a color leaf.
        let dag = |leaf: &str, step: fn(usize) -> String| {
            let mut map = serde_json::Map::from_iter([("v0".into(), leaf.into())]);
            for i in 1..=24 {
                map.insert(format!("v{i}"), step(i - 1).into());
            }
            Theme::from_json_lenient(
                &serde_json::json!({ "cssVars": { "theme": map } }).to_string(),
            )
            .unwrap()
        };
        let (theme, ignored) = dag("1px", |p| format!("calc(var(--v{p}) + var(--v{p}))"));
        assert!(ignored.is_empty(), "{ignored:?}");
        assert_eq!(theme.number("v24"), Some((1u32 << 24) as f32));

        let (theme, ignored) = dag("#ff0000", |p| {
            format!("color-mix(in srgb, var(--v{p}) 50%, var(--v{p}))")
        });
        assert!(ignored.is_empty(), "{ignored:?}");
        assert_eq!(hex(theme.color("v24").unwrap().light), 0xff0000);

        let (theme, ignored) = dag("#ff0000", |p| format!("calc(var(--v{p}) + var(--v{p}))"));
        assert_eq!(theme.number("v24"), None);
        assert_eq!(ignored.len(), 24);

        // Variable chains past `MAX_EXPR_DEPTH` stop instead of overflowing the stack.
        let mut chain = serde_json::Map::from_iter([("v0".into(), "1px".into())]);
        for i in 1..=MAX_EXPR_DEPTH {
            chain.insert(format!("v{i}"), format!("var(--v{})", i - 1).into());
        }
        let (theme, _) = Theme::from_json_lenient(
            &serde_json::json!({ "cssVars": { "theme": chain } }).to_string(),
        )
        .unwrap();
        assert_eq!(theme.number(&format!("v{}", MAX_EXPR_DEPTH - 1)), Some(1.0));
        assert_eq!(theme.number(&format!("v{MAX_EXPR_DEPTH}")), None);
    }

    #[test]
    fn shadows_and_non_token_values_keep_their_import_behavior() {
        for value in [
            "calc(0px + 1px) 1px 2px #0000",
            "calc(1px + 1px) 2px 4px hsl(0 0% 0% / 0.1)",
            "calc(1px + 1px) +2px 4px #0000",
            "calc(1px + 1px) -2px 4px #0000",
            "var(--shadow-x) var(--shadow-y) 4px hsl(0 0% 0% / 0.1)",
            "rgb(0 0 0 / 0.1) 0px 1px 2px, 0px 2px 4px hsl(0 0% 0% / 0.1)",
            "foo-var(1)",
            "myVar(1)",
        ] {
            let json = serde_json::json!({"cssVars": {"theme": {"shadow-sm": value}}}).to_string();
            let (theme, ignored) = Theme::from_json_lenient(&json).unwrap();
            assert!(ignored.is_empty(), "{value}: {ignored:?}");
            assert_eq!(theme.tokens().get("shadow-sm"), None);
        }
    }

    #[test]
    fn unreadable_calc_and_number_var_values_are_listed() {
        let deep = format!(
            "calc({}1px{})",
            "(".repeat(MAX_EXPR_DEPTH),
            ")".repeat(MAX_EXPR_DEPTH)
        );
        let bad_calc = [
            "calc(100% - 4px)",
            "calc(1rem + 2em)",
            "calc(var(--missing) + 4px)",
            "calc(var(--primary) + 4px)",
            "calc(var(--primary, 8px) + 4px)",
            "calc(10px / 0)",
            "calc(10px / (4px - 4px))",
            "calc()",
            "min()",
            "max(8px,)",
            "max(8px 4px)",
            "min(8px, 4px",
            "clamp(1px, 2px)",
            "clamp(1px, 2px, 3px, 4px)",
            "max(var(--missing), 4px)",
            "calc(min(8px, var(--primary)))",
            "max(8px)garbage",
            "calc(10px + 4px",
            "calc(var(--radius) + 4px))",
            "calc(10px) )",
            "calc(10px) foo)",
            "calc(10px)garbage",
            "calc(10px 4px)",
            "calc(var(--radius)+4px)",
            "calc(var(--radius)-4px)",
            "calc(10px -4px)",
            "calc(10px-4px)",
            "calc(10px --4px)",
            "calc(10px +-4px)",
            "calc(-var(--radius))",
            "calc(--4px)",
            "calc(- - 4px)",
            "calc(- 4px)",
            "calc(1e38px * 10)",
            deep.as_str(),
        ];
        for value in bad_calc {
            let json =
                serde_json::json!({"cssVars": {"theme": {"radius-card": value}}}).to_string();
            let (theme, ignored) = Theme::from_json_lenient(&json).unwrap();
            assert_eq!(theme.number("radius-card"), None, "{value}");
            assert_eq!(
                ignored,
                [format!("`radius-card`: {value} is no number")],
                "{value}"
            );
        }

        // Unmatched closing parentheses are reported on colors and `var()` too.
        for (value, reason) in [
            ("rgb(255 0 0))", "is no color"),
            ("rgb(255 0 0) )", "is no color"),
            ("rgb(255 0 0) extra)", "is no color"),
            ("var(--radius))", "is no color or number"),
            ("var(--radius) )", "is no color or number"),
            ("var(--primary))", "is no color or number"),
            ("var(--primary) extra)", "is no color or number"),
        ] {
            let json = serde_json::json!({"cssVars": {"theme": {"x": value}}}).to_string();
            let (theme, ignored) = Theme::from_json_lenient(&json).unwrap();
            assert_eq!(theme.tokens().get("x"), None, "{value}");
            assert_eq!(ignored, [format!("`x`: {value} {reason}")], "{value}");
        }

        for value in [
            "var(--)",
            "var(--radius + 4px, 12px)",
            "var(--a b, #ff0000)",
            "var(--a:b, 12px)",
            "var(--a#b, 12px)",
            "var(--a!important)",
        ] {
            let json = serde_json::json!({"cssVars": {"theme": {"r": value}}}).to_string();
            let (theme, ignored) = Theme::from_json_lenient(&json).unwrap();
            assert_eq!(theme.tokens().get("r"), None, "{value}");
            assert_eq!(ignored, ["`r`: var() names no `--` variable"], "{value}");
        }

        // Indirect syntax errors name the offending referenced token.
        let (_, mut ignored) = Theme::from_json_lenient(
            r#"{ "cssVars": {
                "theme": {
                    "base": "8px",
                    "radius": "var(oops)",
                    "radius-card": "var(--radius)",
                    "radius-popover": "calc(var(--base) + var(--radius))"
                },
                "light": {
                    "primary": "var(--accent",
                    "ring": "var(--primary)"
                }
            } }"#,
        )
        .unwrap();
        ignored.sort();
        assert_eq!(
            ignored,
            [
                "`primary`: unclosed var()",
                "`radius-card`: `radius`: var() names no `--` variable",
                "`radius-popover`: `radius`: var() names no `--` variable",
                "`radius`: var() names no `--` variable",
                "`ring`: `primary`: unclosed var()",
            ]
        );

        // Light and dark keep a valid numeric value symmetrically while still
        // reporting the invalid appearance.
        for (json, expected) in [
            (
                r#"{ "cssVars": { "light": { "r": "calc(100% - 4px)" }, "dark": { "r": "12px" } } }"#,
                "`r`: calc(100% - 4px) is no number",
            ),
            (
                r#"{ "cssVars": { "light": { "r": "12px" }, "dark": { "r": "calc(100% - 4px)" } } }"#,
                "`r`: calc(100% - 4px) is no number",
            ),
            (
                r#"{ "cssVars": { "theme": { "r": "calc(var(--extra) + 4px)" }, "dark": { "extra": "8px" } } }"#,
                "`r`: calc(var(--extra) + 4px) is no number in the light appearance",
            ),
        ] {
            let (theme, ignored) = Theme::from_json_lenient(json).unwrap();
            assert_eq!(theme.number("r"), Some(12.0), "{json}");
            assert_eq!(ignored, [expected], "{json}");
        }
    }

    /// Overrides laid over an app's tokens go over its theme as written:
    /// what the app derives from a color they set follows them, and a
    /// color they name is the app's (#4234).
    #[test]
    fn overrides_go_over_the_apps_theme_as_written() {
        let app = Theme::from_json(
            r##"{ "cssVars": { "light": {
                "primary": "#0000ff", "ring": "var(--primary)", "brand": "#00ff00"
            } } }"##,
        )
        .unwrap()
        .into_tokens();
        // What the core does with an embedding app's overrides
        // (`ThemeTokens::under_host`, `Core::set_host_tokens`).
        let host = theme_overrides(
            r##"{ "cssVars": { "light": {
                "primary": "#ff0000", "accent": "var(--brand)"
            } } }"##,
        )
        .unwrap();
        let combined = host.over(&app);
        let rgb = |name: &str| {
            let c = combined.color(name).unwrap();
            (hex(c.light), hex(c.dark))
        };
        assert_eq!(rgb("primary"), (0xff0000, 0xff0000));
        assert_eq!(rgb("ring"), (0xff0000, 0xff0000));
        assert_eq!(rgb("accent"), (0x00ff00, 0x00ff00));
        assert_eq!(rgb("brand"), (0x00ff00, 0x00ff00));
    }

    #[test]
    fn overrides_follow_the_app_per_appearance_and_keep_what_they_cannot_name() {
        let app = Theme::from_json(
            r##"{ "cssVars": {
                "light": { "success": "#00aa00", "x-chart-up": "var(--success)",
                           "edge": "color-mix(in srgb, var(--primary) 50%, transparent)" },
                "dark": { "success": "#00ff00" }
            } }"##,
        )
        .unwrap()
        .into_tokens();
        let host = theme_overrides(
            r##"{ "cssVars": {
                "light": { "success": "#0000aa", "primary": "#ff0000",
                           "ring": "var(--x-chart-up)", "accent": "var(--nothing)" },
                "dark": { "success": "#0000ff" }
            } }"##,
        )
        .unwrap();
        let combined = host.over(&app);
        let rgb = |name: &str| {
            let c = combined.color(name).unwrap();
            (hex(c.light), hex(c.dark))
        };
        // The app's derivations follow the host, per appearance, through
        // `color-mix()` too.
        assert_eq!(rgb("x-chart-up"), (0x0000aa, 0x0000ff));
        assert_eq!(rgb("ring"), (0x0000aa, 0x0000ff));
        let edge = combined.color("edge").unwrap();
        assert_eq!(hex(edge.light), 0xff0000);
        assert!((edge.light.a - 0.5).abs() < 0.01);
        // An override naming no color anywhere leaves the app's.
        assert_eq!(combined.color("accent"), app.color("accent"));
        // A plain override wins over an app's derivation, and overrides
        // that do not touch what it derives from leave it.
        let ring = theme_overrides(r##"{ "cssVars": { "light": { "ring": "#123456" } } }"##)
            .unwrap()
            .over(&app);
        assert_eq!(hex(ring.color("ring").unwrap().light), 0x123456);
        let other = theme_overrides(r##"{ "cssVars": { "light": { "muted": "#123456" } } }"##)
            .unwrap()
            .over(&app);
        assert_eq!(other.color("x-chart-up"), app.color("x-chart-up"));
        // Overrides naming a color only the app may have are not reported.
        let mut tokens = Tokens::default();
        let ignored = apply_onto(
            &mut tokens,
            &DEFAULT_TOKENS,
            r##"{ "cssVars": { "light": { "accent": "var(--brand)" }, "dark": { "ring": "var(--brand)" } } }"##,
            Layer::Overrides,
        )
        .unwrap();
        assert!(ignored.is_empty(), "{ignored:?}");
        assert_eq!(tokens.color("accent"), None);
    }

    /// An override given in `dark` only keeps the app's light color, as
    /// CSS's `.dark { }` does: plain, named by the app's derivations, or
    /// itself a `var()`.
    #[test]
    fn a_dark_only_override_keeps_the_apps_light() {
        let app = Theme::from_json(
            r##"{ "cssVars": {
                "light": { "primary": "#0000ff", "ring": "var(--primary)",
                           "success": "#00aa00", "brand": "#00ff00" },
                "dark": { "primary": "#000088", "success": "#008800", "brand": "#008800" }
            } }"##,
        )
        .unwrap()
        .into_tokens();
        let over = |json: &str| {
            let tokens = theme_overrides(json).unwrap().over(&app);
            move |name: &str| {
                let c = tokens.color(name).unwrap();
                (hex(c.light), hex(c.dark))
            }
        };
        // Plain: a default theme's token and one only the app has.
        let rgb =
            over(r##"{ "cssVars": { "dark": { "primary": "#ff0000", "success": "#0000ff" } } }"##);
        assert_eq!(rgb("primary"), (0x0000ff, 0xff0000));
        assert_eq!(rgb("ring"), (0x0000ff, 0xff0000));
        assert_eq!(rgb("success"), (0x00aa00, 0x0000ff));
        // A `var()`: the light is the app's `var(--primary)`.
        let rgb = over(r##"{ "cssVars": { "dark": { "ring": "var(--brand)" } } }"##);
        assert_eq!(rgb("ring"), (0x0000ff, 0x008800));
        // ... which follows a light override.
        let rgb = over(
            r##"{ "cssVars": { "light": { "primary": "#ff0000" }, "dark": { "ring": "var(--brand)" } } }"##,
        );
        assert_eq!(rgb("ring"), (0xff0000, 0x008800));
        // Overrides naming a number resolve as numbers and keep no color source.
        let mut tokens = Tokens::default();
        let ignored = apply_onto(
            &mut tokens,
            &DEFAULT_TOKENS,
            r##"{ "cssVars": { "light": { "radius-card": "var(--radius)" } } }"##,
            Layer::Overrides,
        )
        .unwrap();
        assert!(ignored.is_empty(), "{ignored:?}");
        assert_eq!(tokens.number("radius-card"), Some(10.0));
        assert_eq!(tokens.color("radius-card"), None);
        assert_eq!(tokens.over(&app).color("radius-card"), None);
        // Overrides naming a font or an unreadable `calc()` are reported and
        // keep no color source.
        let mut base = DEFAULT_TOKENS.clone();
        base.set_font("font-sans", "Inter");
        let mut tokens = Tokens::default();
        let ignored = apply_onto(
            &mut tokens,
            &base,
            r##"{ "cssVars": { "light": {
                "from-font": "var(--font-sans)",
                "from-calc": "calc(var(--brand) + 4px)"
            } } }"##,
            Layer::Overrides,
        )
        .unwrap();
        assert_eq!(
            ignored,
            [
                "`from-calc`: calc(var(--brand) + 4px) is no number",
                "`from-font`: var(--font-sans) is no color or number",
            ]
        );
        assert!(tokens.is_empty());
    }

    /// A whole theme's color given in `dark` only keeps its light (the
    /// default's) over an app's tokens: a GPUI host's theme
    /// (`set_theme_json`), laid over the app's like overrides are.
    #[test]
    fn a_whole_themes_dark_only_color_keeps_its_light_over_an_app() {
        let host = Theme::from_json(
            r##"{ "cssVars": { "light": { "brand": "#00ff00" }, "dark": { "ring": "var(--brand)" } } }"##,
        )
        .unwrap();
        let default_ring = Theme::default().ring;
        assert_eq!(hex(host.ring.light), hex(default_ring.light));
        let app = Theme::from_json(
            r##"{ "cssVars": { "light": { "ring": "#0000ff" }, "dark": { "ring": "#000088" } } }"##,
        )
        .unwrap()
        .into_tokens();
        let ring = host.tokens().over(&app).color("ring").unwrap();
        assert_eq!(hex(ring.light), hex(default_ring.light));
        assert_eq!(hex(ring.dark), 0x00ff00);
        // Overrides over it, and the result over the app (GPUI's
        // `Surface::host_tokens`, then the core): the same.
        let overrides =
            theme_overrides(r##"{ "cssVars": { "light": { "muted": "#123456" } } }"##).unwrap();
        let ring = overrides
            .over(host.tokens())
            .over(&app)
            .color("ring")
            .unwrap();
        assert_eq!(hex(ring.light), hex(default_ring.light));
        assert_eq!(hex(ring.dark), 0x00ff00);
    }
}
