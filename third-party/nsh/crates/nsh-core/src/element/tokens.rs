//! Design tokens: colors with a light and a dark value, numbers and font
//! families, by name (`muted-foreground`, `radius`, `font-sans`). The core
//! gives no name a meaning but `font-sans`, the app's default font (as
//! Tailwind's `--font-sans` is a page's), and has none of its own: a UI set
//! brings them (`nsh-base`'s theme, through
//! [`super::Registry::tokens_from`]), an app sets its own, an embedding app
//! its own over those ([`crate::Core::set_host_tokens`]).
//!
//! A name is a CSS custom property's without its `--`: Tailwind classes name
//! every token as they name a theme variable (`bg-muted`, `bg-up/30`,
//! `rounded-(--radius)`, `font-(family-name:--font-mono)`;
//! `tailwind/theme.rs`), TS reads them with `nsh`'s `token()`, and Rust
//! components with [`super::tokens`].

mod number;

use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

pub use self::number::{
    MAX_EXPR_DEPTH, NumberKind, TokenNumber, find_var_open, parse_var_call, resolve_number_vars,
};
use super::style::AdaptiveColor;
use crate::{color::Hsla, style::Color};

/// The app's default font family's token: Tailwind's `--font-sans`.
pub const FONT_SANS: &str = "font-sans";

/// The monospaced font family's token: Tailwind's `--font-mono`.
pub const FONT_MONO: &str = "font-mono";

/// Design tokens by name: colors with a value per appearance, numbers and
/// font families. The default has none.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Tokens {
    colors: FxHashMap<Box<str>, AdaptiveColor>,
    /// The colors written with others (`var(--primary)`) or in one
    /// appearance only, as written: laid over or under other tokens, they
    /// are worked out again from the result ([`Tokens::over`]), as CSS
    /// custom properties cascade.
    sources: FxHashMap<Box<str>, ColorSource>,
    numbers: FxHashMap<Box<str>, f32>,
    /// The numbers written with others (`calc(var(--radius) - 4px)`), as
    /// written: laid over or under other tokens, they are worked out again
    /// from the result ([`Tokens::over`]), as colors' sources are.
    number_sources: FxHashMap<Box<str>, Arc<str>>,
    /// The numbers written without a length unit (`1.4286`, not `20px` or
    /// `1.25rem`): a factor where a length or a factor may go, as a
    /// `text-<step>--line-height` (a multiple of the size, as in CSS).
    /// A number set by [`Tokens::set_number`] alone is a length.
    unitless: FxHashSet<Box<str>>,
    fonts: FxHashMap<Box<str>, Arc<str>>,
}

/// How a color was written, per appearance.
#[derive(Debug, Clone, PartialEq)]
struct ColorSource {
    light: Written,
    dark: Written,
}

/// What a color is in one appearance.
#[derive(Debug, Clone, PartialEq)]
enum Written {
    /// A CSS value (one that is no color, `12px`, gives way to the other
    /// appearance's color).
    Value(Arc<str>),
    /// Not written in this appearance: the color the tokens under have
    /// there (a `dark`-only override keeps the app's light color).
    Under,
}

impl Written {
    fn of(value: Option<&str>) -> Self {
        value.map_or(Self::Under, |v| Self::Value(v.into()))
    }
}

impl ColorSource {
    fn get(&self, dark: bool) -> &Written {
        if dark { &self.dark } else { &self.light }
    }
}

/// Working out the colors of [`Tokens::sources`], per appearance.
struct Resolve<'a> {
    tokens: &'a Tokens,
    /// The colors in a cycle, light and dark: they keep theirs.
    cyclic: [FxHashSet<Box<str>>; 2],
    /// What each color is as written in an appearance, once worked out.
    memo: FxHashMap<(Box<str>, bool), Option<Hsla>>,
    /// The colors being worked out, which one in a cycle only through
    /// another appearance (one with no color there takes the other's)
    /// meets again: it names no color there.
    busy: FxHashSet<(Box<str>, bool)>,
    /// Whether what is being worked out met one in `busy`: then it is not
    /// kept in `memo`.
    truncated: bool,
}

impl Resolve<'_> {
    /// The color named `name` in one appearance: as written there, else as
    /// written in the other (a color in one appearance only is both's),
    /// else what it is now.
    fn color(&mut self, name: &str, dark: bool) -> Option<Hsla> {
        let pick = |c: AdaptiveColor| if dark { c.dark } else { c.light };
        let now = self.tokens.colors.get(name).copied();
        if !self.tokens.sources.contains_key(name) {
            return now.map(pick);
        }
        self.written(name, dark)
            .or_else(|| self.written(name, !dark))
            .or_else(|| now.map(pick))
    }

    /// The color the source of `name` is as written in one appearance.
    fn written(&mut self, name: &str, dark: bool) -> Option<Hsla> {
        let key = (Box::<str>::from(name), dark);
        if let Some(color) = self.memo.get(&key) {
            return *color;
        }
        let tokens = self.tokens;
        let now = tokens
            .colors
            .get(name)
            .map(|c| if dark { c.dark } else { c.light });
        let value = match tokens.sources[name].get(dark) {
            _ if self.cyclic[dark as usize].contains(name) => return now,
            Written::Under => return now,
            Written::Value(value) => value,
        };
        if !self.busy.insert(key.clone()) {
            self.truncated = true;
            return None;
        }
        let outer = std::mem::take(&mut self.truncated);
        let color = resolve_color_vars(name, value, |var| Ok(self.color(var, dark)))
            .ok()
            .flatten();
        self.busy.remove(&key);
        if !self.truncated {
            self.memo.insert(key, color);
        }
        self.truncated |= outer;
        color
    }
}

/// Working out the numbers of [`Tokens::number_sources`].
struct ResolveNumbers<'a> {
    tokens: &'a Tokens,
    /// The numbers in a cycle: they keep theirs.
    cyclic: FxHashSet<Box<str>>,
    /// What each number is as written, once worked out.
    memo: FxHashMap<Box<str>, Option<TokenNumber>>,
    /// The numbers being worked out, which one in a cycle only through a
    /// fallback meets again: it is none there.
    busy: FxHashSet<Box<str>>,
    /// Whether what is being worked out met one in `busy`: then it is not
    /// kept in `memo`.
    truncated: bool,
}

impl ResolveNumbers<'_> {
    /// What a `var()` met at nesting `depth` names `name` as, as
    /// [`resolve_number_vars`] takes it: a number as written, else as it
    /// is now; none for a color or a font; `None` for no token (as a
    /// number written with others that is none).
    fn var(&mut self, name: &str, depth: usize) -> Option<Option<TokenNumber>> {
        let tokens = self.tokens;
        if tokens.number_sources.contains_key(name)
            && let Some(n) = self.written(name, depth)
        {
            return Some(Some(n));
        }
        if let Some(n) = TokenNumber::of(tokens, name) {
            return Some(Some(n));
        }
        let named = tokens.colors.contains_key(name) || tokens.fonts.contains_key(name);
        named.then_some(None)
    }

    /// The number the source of `name` is as written, read at nesting
    /// `depth`.
    fn written(&mut self, name: &str, depth: usize) -> Option<TokenNumber> {
        if self.cyclic.contains(name) {
            return None;
        }
        if let Some(n) = self.memo.get(name) {
            return *n;
        }
        if depth >= MAX_EXPR_DEPTH || !self.busy.insert(name.into()) {
            self.truncated = true;
            return None;
        }
        let tokens = self.tokens;
        let value = &tokens.number_sources[name];
        let outer = std::mem::take(&mut self.truncated);
        let number =
            resolve_number_vars(
                name,
                value,
                depth + 1,
                |var, depth| Ok(self.var(var, depth)),
            )
            .ok()
            .flatten()
            .map(|n| TokenNumber {
                value: if n.value == 0.0 { 0.0 } else { n.value },
                ..n
            });
        self.busy.remove(name);
        if !self.truncated {
            self.memo.insert(name.into(), number);
        }
        self.truncated |= outer;
        number
    }
}

/// `color` as CSS writes it.
fn css_hex(color: Hsla) -> Arc<str> {
    format!("#{:08x}", Color::from(color).0).into()
}

/// A token's value.
#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    /// A color, per appearance.
    Color(AdaptiveColor),
    /// A number: a length in points, or a unitless quantity.
    Number(f32),
    /// A font family.
    Font(Arc<str>),
}

/// Makes the tokens of a theme file's content (`Some`), or the defaults
/// (`None`), with what of the file it left out (a value it cannot read):
/// how a UI set reads the app's theme ([`super::Registry::tokens_from`]).
/// `Err`: the content is no theme file at all.
pub type TokenSource = fn(Option<&str>) -> Result<(Tokens, Vec<String>), String>;

/// The tokens a surface is drawn with once the app's theme file reaches its
/// root ([`crate::Core::theme_tokens`]). The entry hands the theme to the
/// renderer in the turn of its first render, before the theme's op reaches
/// the core: JS reads the tokens from here meanwhile, so its first render
/// already has them (`token()` of `nsh`).
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct ThemeTokens {
    /// How the UI sets read a theme file (`None`: none does).
    source: Option<TokenSource>,
    /// The embedding app's tokens, which win over the app's.
    host: Option<Arc<Tokens>>,
}

impl ThemeTokens {
    pub(crate) fn new(source: Option<TokenSource>, host: Option<Arc<Tokens>>) -> Self {
        Self { source, host }
    }

    /// The tokens drawn with when the app's theme file is `json`: its own
    /// under the embedding app's, as the core makes them. `None`: no UI set
    /// reads themes, or `json` is not one (the core reports it when the
    /// theme reaches it).
    pub fn of(&self, json: &str) -> Option<Tokens> {
        let (app, _) = (self.source?)(Some(json)).ok()?;
        Some(self.under_host(app))
    }

    /// [`ThemeTokens::of`] for a theme file that must be read whole (`nsh`'s
    /// `setTheme`): `Err` names each value it cannot read, `; `-separated.
    /// `None`: no UI set reads themes.
    pub fn checked(&self, json: &str) -> Option<Result<Tokens, String>> {
        Some(match (self.source?)(Some(json)) {
            Ok((app, left_out)) if left_out.is_empty() => Ok(self.under_host(app)),
            Ok((_, left_out)) => Err(left_out.join("; ")),
            Err(e) => Err(e),
        })
    }

    /// `app` under the embedding app's tokens.
    fn under_host(&self, app: Tokens) -> Tokens {
        match &self.host {
            Some(host) => host.over(&app),
            None => app,
        }
    }
}

impl Tokens {
    /// The color named `name`.
    pub fn color(&self, name: &str) -> Option<AdaptiveColor> {
        self.colors.get(name).copied()
    }

    /// Sets the color named `name`.
    pub fn set_color(&mut self, name: &str, color: AdaptiveColor) {
        self.sources.remove(name);
        self.colors.insert(name.into(), color);
    }

    /// Keeps how the color named `name` was written in each appearance
    /// when it names others (`var(--primary)`) or is written in one
    /// appearance only (`None`: not written there, the tokens under it
    /// decide), after [`Tokens::set_color`] set what it is now: tokens
    /// laid over or under these work it out again ([`Tokens::over`]). For
    /// the UI sets that read theme files.
    #[doc(hidden)]
    pub fn set_color_source(&mut self, name: &str, light: Option<&str>, dark: Option<&str>) {
        self.sources.insert(
            name.into(),
            ColorSource {
                light: Written::of(light),
                dark: Written::of(dark),
            },
        );
    }

    /// The number named `name`.
    pub fn number(&self, name: &str) -> Option<f32> {
        self.numbers.get(name).copied()
    }

    /// Sets the number named `name`.
    pub fn set_number(&mut self, name: &str, value: f32) {
        self.unitless.remove(name);
        self.number_sources.remove(name);
        self.numbers.insert(name.into(), value);
    }

    /// Keeps how the number named `name` was written when it names others
    /// (`calc(var(--radius) - 4px)`), after [`Tokens::set_number`] set
    /// what it is now, if it is one yet (an override naming a number only
    /// the tokens under it have is not): tokens laid over or under these
    /// work it out again ([`Tokens::over`]). For the UI sets that read
    /// theme files.
    #[doc(hidden)]
    pub fn set_number_source(&mut self, name: &str, value: &str) {
        self.number_sources.insert(name.into(), value.into());
    }

    /// Marks the number named `name`, after [`Tokens::set_number`] set it,
    /// as written without a length unit (`1.4286`, `calc(1.25 / 0.875)`):
    /// where a length or a factor may go, it is a factor. For the UI sets
    /// that read theme files.
    #[doc(hidden)]
    pub fn mark_unitless(&mut self, name: &str) {
        if self.numbers.contains_key(name) {
            self.unitless.insert(name.into());
        }
    }

    /// Whether the number named `name` was written without a length unit
    /// ([`Tokens::mark_unitless`]); `false` for a length and for a name
    /// that is no number. For the UI sets that read theme files.
    #[doc(hidden)]
    pub fn is_unitless(&self, name: &str) -> bool {
        self.unitless.contains(name)
    }

    /// The font family named `name` ([`FONT_SANS`], [`FONT_MONO`], ...).
    pub fn font(&self, name: &str) -> Option<&Arc<str>> {
        self.fonts.get(name)
    }

    /// Sets the font family named `name`.
    pub fn set_font(&mut self, name: &str, family: impl Into<Arc<str>>) {
        self.fonts.insert(name.into(), family.into());
    }

    /// The token named `name`, of any kind (a color first, as classes take
    /// it).
    pub fn get(&self, name: &str) -> Option<Token> {
        if let Some(c) = self.colors.get(name) {
            return Some(Token::Color(*c));
        }
        if let Some(n) = self.numbers.get(name) {
            return Some(Token::Number(*n));
        }
        self.fonts.get(name).cloned().map(Token::Font)
    }

    /// Whether it has no token.
    pub fn is_empty(&self) -> bool {
        self.colors.is_empty()
            && self.sources.is_empty()
            && self.numbers.is_empty()
            && self.number_sources.is_empty()
            && self.fonts.is_empty()
    }

    /// Each color by name.
    pub fn colors(&self) -> impl Iterator<Item = (&str, AdaptiveColor)> {
        self.colors.iter().map(|(k, c)| (&**k, *c))
    }

    /// Each number by name.
    pub fn numbers(&self) -> impl Iterator<Item = (&str, f32)> {
        self.numbers.iter().map(|(k, n)| (&**k, *n))
    }

    /// Each font family by name.
    pub fn fonts(&self) -> impl Iterator<Item = (&str, &Arc<str>)> {
        self.fonts.iter().map(|(k, f)| (&**k, f))
    }

    /// `self` with the tokens of `base` it does not have. The colors and
    /// numbers of either written with others (`var(--primary)`,
    /// `calc(var(--radius) - 4px)`) are worked out again from the result,
    /// as CSS custom properties cascade: `base`'s `ring: var(--primary)` is
    /// `self`'s `primary` when `self` sets one, `base`'s `radius-sm` follows
    /// `self`'s `radius`, and `self`'s `var(--brand)` names `base`'s
    /// `brand`. An appearance `self` did not write (a `dark`-only override)
    /// is `base`'s. One that names no color or number there, or names
    /// itself through others, keeps the value it had. A number keeps the
    /// kind it is worked out to ([`Tokens::is_unitless`]).
    pub fn over(&self, base: &Tokens) -> Tokens {
        let mut out = base.clone();
        if !out.sources.is_empty() {
            for name in self.colors.keys() {
                out.sources.remove(name);
            }
        }
        out.colors
            .extend(self.colors.iter().map(|(k, c)| (k.clone(), *c)));
        for (name, source) in &self.sources {
            let under = |written: &Written, dark: bool| match written {
                Written::Under => base.written(name, dark),
                value => value.clone(),
            };
            let source = ColorSource {
                light: under(&source.light, false),
                dark: under(&source.dark, true),
            };
            out.sources.insert(name.clone(), source);
        }
        out.numbers
            .extend(self.numbers.iter().map(|(k, n)| (k.clone(), *n)));
        for name in self.numbers.keys() {
            out.number_sources.remove(name);
            if self.unitless.contains(name) {
                out.unitless.insert(name.clone());
            } else {
                out.unitless.remove(name);
            }
        }
        out.number_sources.extend(
            self.number_sources
                .iter()
                .map(|(k, v)| (k.clone(), v.clone())),
        );
        out.fonts
            .extend(self.fonts.iter().map(|(k, f)| (k.clone(), f.clone())));
        out.resolve_sources();
        out.resolve_number_sources();
        out
    }

    /// Works out each number written with others from the tokens now, as
    /// [`Tokens::resolve_sources`] does colors: the numbers naming
    /// themselves through others keep theirs, and what names them reads
    /// those.
    fn resolve_number_sources(&mut self) {
        if self.number_sources.is_empty() {
            return;
        }
        let mut resolve = ResolveNumbers {
            tokens: self,
            cyclic: self.cyclic_number_sources(),
            memo: FxHashMap::default(),
            busy: FxHashSet::default(),
            truncated: false,
        };
        let numbers: Vec<(Box<str>, TokenNumber)> = self
            .number_sources
            .keys()
            .filter_map(|name| Some((name.clone(), resolve.written(name, 0)?)))
            .collect();
        for (name, n) in numbers {
            self.numbers.insert(name.clone(), n.value);
            // A kind the parts leave unknown is a length, as read from a
            // theme file.
            if n.kind == NumberKind::Unitless {
                self.unitless.insert(name);
            } else {
                self.unitless.remove(&name);
            }
        }
    }

    /// The numbers with a source that names themselves through the
    /// sources of others.
    fn cyclic_number_sources(&self) -> FxHashSet<Box<str>> {
        let named: FxHashMap<&str, Vec<&str>> = self
            .number_sources
            .iter()
            .map(|(name, value)| {
                let names = number::var_names(value)
                    .into_iter()
                    .filter(|var| self.number_sources.contains_key(*var))
                    .collect();
                (&**name, names)
            })
            .collect();
        let reaches_itself = |start: &str| {
            let mut seen = FxHashSet::default();
            let mut stack = named[start].clone();
            while let Some(name) = stack.pop() {
                if name == start {
                    return true;
                }
                if seen.insert(name) {
                    stack.extend(&named[name]);
                }
            }
            false
        };
        named
            .keys()
            .filter(|name| reaches_itself(name))
            .map(|name| (*name).into())
            .collect()
    }

    /// How the color named `name` is written in one appearance, for tokens
    /// laid over these: as written here, else what it is here.
    fn written(&self, name: &str, dark: bool) -> Written {
        let source = self.sources.get(name);
        match source.map(|s| if dark { &s.dark } else { &s.light }) {
            Some(Written::Value(value)) => Written::Value(value.clone()),
            _ => match self.colors.get(name) {
                Some(c) => Written::Value(css_hex(if dark { c.dark } else { c.light })),
                None => Written::Under,
            },
        }
    }

    /// Works out each color written with others from the tokens now. The
    /// colors naming themselves through others, in an appearance, keep
    /// theirs there, and what names them reads those, so the result does
    /// not depend on the order the colors are visited in.
    fn resolve_sources(&mut self) {
        if self.sources.is_empty() {
            return;
        }
        let mut resolve = Resolve {
            tokens: self,
            cyclic: [self.cyclic_sources(false), self.cyclic_sources(true)],
            memo: FxHashMap::default(),
            busy: FxHashSet::default(),
            truncated: false,
        };
        let colors: Vec<(Box<str>, AdaptiveColor)> = self
            .sources
            .keys()
            .filter_map(|name| {
                let light = resolve.color(name, false);
                let dark = resolve.color(name, true);
                let color = match (light, dark) {
                    (Some(light), Some(dark)) => AdaptiveColor { light, dark },
                    (Some(color), None) | (None, Some(color)) => color.into(),
                    (None, None) => return None,
                };
                Some((name.clone(), color))
            })
            .collect();
        self.colors.extend(colors);
    }

    /// The colors with a source whose value in one appearance names
    /// themselves through the values of others in that appearance.
    fn cyclic_sources(&self, dark: bool) -> FxHashSet<Box<str>> {
        let named: FxHashMap<&str, Vec<String>> = self
            .sources
            .iter()
            .map(|(name, source)| {
                let mut names = Vec::new();
                if let Written::Value(value) = source.get(dark) {
                    // Only the names matter: each `var()` reads as a color.
                    let _ = resolve_color_vars(name, value, |var| {
                        if self.sources.contains_key(var) {
                            names.push(var.to_owned());
                        }
                        Ok(Some(Hsla::default()))
                    });
                }
                (&**name, names)
            })
            .collect();
        let reaches_itself = |start: &str| {
            let mut seen = FxHashSet::default();
            let mut stack: Vec<&str> = named[start].iter().map(String::as_str).collect();
            while let Some(name) = stack.pop() {
                if name == start {
                    return true;
                }
                if seen.insert(name) {
                    stack.extend(named[name].iter().map(String::as_str));
                }
            }
            false
        };
        named
            .keys()
            .filter(|name| reaches_itself(name))
            .map(|name| (*name).into())
            .collect()
    }
}

/// The color CSS value `value` (token `name`'s) is, each `var(--x)` in it
/// (`var(--x, fallback)`, in `color-mix()` too) the color `var` gives for
/// `x`, else its fallback. `None`: it is no color, or a `var()` names no
/// color and has no fallback. `Err`: a `var()` that does not read, or
/// what `var` returns. For the UI sets that read theme files.
#[doc(hidden)]
pub fn resolve_color_vars(
    name: &str,
    value: &str,
    mut var: impl FnMut(&str) -> Result<Option<Hsla>, String>,
) -> Result<Option<Hsla>, String> {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find("var(") {
        out.push_str(&rest[..start]);
        let inner = &rest[start + 4..];
        let mut depth = 1;
        let end = inner
            .char_indices()
            .find(|&(_, c)| {
                depth += match c {
                    '(' => 1,
                    ')' => -1,
                    _ => 0,
                };
                depth == 0
            })
            .map(|(i, _)| i)
            .ok_or_else(|| format!("`{name}`: unclosed var()"))?;
        let (name_of, fallback) = match inner[..end].split_once(',') {
            Some((v, f)) => (v.trim(), Some(f.trim())),
            None => (inner[..end].trim(), None),
        };
        let Some(named) = name_of.strip_prefix("--") else {
            return Err(format!("`{name}`: var() names no `--` variable"));
        };
        match var(named)? {
            Some(c) => out.push_str(&format!("#{:08x}", Color::from(c).0)),
            None => match fallback {
                Some(f) => out.push_str(f),
                None => return Ok(None),
            },
        }
        rest = &inner[end + 1..];
    }
    out.push_str(rest);
    Ok(Color::parse(&out).map(Hsla::from))
}

/// Tokens as apps have them (`nsh-base`'s default theme's and a few of an
/// app's own), for the core's tests.
#[cfg(test)]
pub(crate) fn sample() -> Tokens {
    let mut tokens = Tokens::default();
    for (key, light, dark) in [
        ("background", 0xffffff, 0x0a0a0a),
        ("foreground", 0x0a0a0a, 0xfafafa),
        ("border", 0xe5e5e5, 0x262626),
        ("ring", 0xa3a3a3, 0x525252),
        ("muted", 0xf5f5f5, 0x262626),
        ("muted-foreground", 0x737373, 0xa3a3a3),
        ("accent", 0xf5f5f5, 0x262626),
        ("primary", 0x171717, 0xfafafa),
        ("primary-active", 0x0a0a0a, 0xe5e5e5),
        ("primary-foreground", 0xfafafa, 0x171717),
        ("popover", 0xffffff, 0x0a0a0a),
        ("popover-foreground", 0x0a0a0a, 0xfafafa),
    ] {
        tokens.set_color(key, AdaptiveColor::rgb(light, dark));
    }
    for (key, n) in [("radius", 12.0), ("radius-lg", 16.0), ("font-size", 16.0)] {
        tokens.set_number(key, n);
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::rgb;

    #[test]
    fn tokens_over_others_win_and_keep_the_rest() {
        let mut base = Tokens::default();
        base.set_color("primary", rgb(0x111111).into());
        base.set_color("ring", rgb(0x222222).into());
        base.set_number("radius", 12.0);
        base.set_font(FONT_SANS, "Inter");
        let mut top = Tokens::default();
        top.set_color("primary", rgb(0x333333).into());
        top.set_number("radius-card", 10.0);
        top.set_font(FONT_MONO, "Iosevka");
        let tokens = top.over(&base);
        assert_eq!(tokens.color("primary"), Some(rgb(0x333333).into()));
        assert_eq!(tokens.color("ring"), Some(rgb(0x222222).into()));
        assert_eq!(tokens.number("radius"), Some(12.0));
        assert_eq!(tokens.number("radius-card"), Some(10.0));
        assert_eq!(tokens.font(FONT_SANS).map(|f| &**f), Some("Inter"));
        assert_eq!(tokens.font(FONT_MONO).map(|f| &**f), Some("Iosevka"));
        assert!(Tokens::default().is_empty());
    }

    /// A number keeps whether it was written without a unit over and
    /// under others; `set_number` makes it a length.
    #[test]
    fn unitless_numbers_keep_their_kind_over_others() {
        let mut base = Tokens::default();
        base.set_number("ratio", 1.5);
        base.mark_unitless("ratio");
        base.set_number("length", 20.0);
        base.set_number("flips", 2.0);
        base.mark_unitless("flips");
        base.mark_unitless("missing");
        assert!(base.is_unitless("ratio"));
        assert!(!base.is_unitless("length"));
        assert!(!base.is_unitless("missing"));
        let mut top = Tokens::default();
        top.set_number("flips", 24.0);
        top.set_number("length", 1.25);
        top.mark_unitless("length");
        let tokens = top.over(&base);
        assert!(tokens.is_unitless("ratio"));
        assert!(tokens.is_unitless("length"));
        assert!(!tokens.is_unitless("flips"));
        let mut set = tokens.clone();
        set.set_number("ratio", 1.5);
        assert!(!set.is_unitless("ratio"));
        assert_ne!(set, tokens);
    }

    /// A color with a source: `light` / `dark` as written, `color` what it
    /// is now.
    fn derived(tokens: &mut Tokens, name: &str, color: AdaptiveColor, light: &str, dark: &str) {
        tokens.set_color(name, color);
        tokens.set_color_source(name, Some(light), Some(dark));
    }

    #[test]
    fn colors_written_with_others_are_worked_out_again_over_and_under() {
        let mut base = Tokens::default();
        base.set_color("primary", rgb(0x0000ff).into());
        base.set_color("brand", AdaptiveColor::rgb(0x00ff00, 0x008800));
        derived(
            &mut base,
            "ring",
            rgb(0x0000ff).into(),
            "var(--primary)",
            "var(--primary)",
        );
        derived(
            &mut base,
            "edge",
            rgb(0x0000ff).into(),
            "color-mix(in srgb, var(--ring) 50%, transparent)",
            "var(--ring)",
        );
        let mut top = Tokens::default();
        top.set_color("primary", AdaptiveColor::rgb(0xff0000, 0xaa0000));
        // Names a color only `base` has: none of its own yet.
        top.set_color_source("accent", Some("var(--brand)"), Some("var(--brand)"));
        assert!(!top.is_empty());

        let tokens = top.over(&base);
        // `base`'s derivations follow `top`, per appearance and through
        // others.
        assert_eq!(
            tokens.color("ring"),
            Some(AdaptiveColor::rgb(0xff0000, 0xaa0000))
        );
        let edge = tokens.color("edge").unwrap();
        assert_eq!(Color::from(edge.light).0 >> 8, 0xff0000);
        assert!((edge.light.a - 0.5).abs() < 0.01);
        assert_eq!(Color::from(edge.dark).0 >> 8, 0xaa0000);
        // `top`'s names `base`'s.
        assert_eq!(
            tokens.color("accent"),
            Some(AdaptiveColor::rgb(0x00ff00, 0x008800))
        );
        // Laid under others again, they still follow.
        let mut again = Tokens::default();
        again.set_color("brand", rgb(0x123456).into());
        assert_eq!(
            again.over(&tokens).color("accent"),
            Some(rgb(0x123456).into())
        );

        // A plain color wins over a derivation, and stays plain under
        // others.
        let mut plain = Tokens::default();
        plain.set_color("ring", rgb(0x654321).into());
        let tokens = plain.over(&base);
        assert_eq!(tokens.color("ring"), Some(rgb(0x654321).into()));
        assert_eq!(top.over(&tokens).color("ring"), Some(rgb(0x654321).into()));
        // `set_color` drops the source.
        let mut set = base.clone();
        set.set_color("ring", rgb(0x111111).into());
        assert_eq!(top.over(&set).color("ring"), Some(rgb(0x111111).into()));
    }

    #[test]
    fn a_color_naming_nothing_keeps_what_it_had() {
        let mut base = Tokens::default();
        base.set_color("p", rgb(0x111111).into());
        derived(
            &mut base,
            "lost",
            rgb(0x222222).into(),
            "var(--gone)",
            "var(--gone)",
        );
        derived(
            &mut base,
            "fallback",
            rgb(0x333333).into(),
            "var(--gone, #444444)",
            "var(--gone, #444444)",
        );
        // One appearance only: that color is both's.
        derived(&mut base, "half", rgb(0x555555).into(), "var(--p)", "12px");
        let mut top = Tokens::default();
        top.set_color("c", rgb(0x666666).into());
        let tokens = top.over(&base);
        assert_eq!(tokens.color("lost"), Some(rgb(0x222222).into()));
        assert_eq!(tokens.color("fallback"), Some(rgb(0x444444).into()));
        assert_eq!(tokens.color("half"), Some(rgb(0x111111).into()));
        assert_eq!(tokens.color("c"), Some(rgb(0x666666).into()));
        // `resolve_color_vars`' errors.
        let none = |_: &str| Ok(None);
        assert!(resolve_color_vars("x", "var(--a", none).is_err());
        assert!(resolve_color_vars("x", "var(a)", none).is_err());
        assert_eq!(resolve_color_vars("x", "var(--a)", none), Ok(None));
    }

    /// Colors naming each other across layers (the app's
    /// `ring: var(--primary)`, the host's `primary: var(--ring)`) keep the
    /// colors they had, whichever the walk meets first, and what names
    /// them reads those.
    #[test]
    fn colors_naming_each_other_across_layers_keep_theirs() {
        let mut base = Tokens::default();
        derived(
            &mut base,
            "ring",
            rgb(0x111111).into(),
            "var(--primary)",
            "var(--primary)",
        );
        base.set_color("primary", rgb(0x222222).into());
        derived(
            &mut base,
            "edge",
            rgb(0x333333).into(),
            "var(--ring)",
            "var(--ring)",
        );
        let mut top = Tokens::default();
        top.set_color("primary", rgb(0x444444).into());
        top.set_color_source("primary", Some("var(--ring)"), Some("var(--ring)"));
        top.set_color_source("focus", Some("var(--primary)"), Some("var(--primary)"));
        let tokens = top.over(&base);
        assert_eq!(tokens.color("ring"), Some(rgb(0x111111).into()));
        assert_eq!(tokens.color("primary"), Some(rgb(0x444444).into()));
        assert_eq!(tokens.color("edge"), Some(rgb(0x111111).into()));
        assert_eq!(tokens.color("focus"), Some(rgb(0x444444).into()));
        // The same cycle the other way round: each still keeps its own.
        let mut base = Tokens::default();
        derived(
            &mut base,
            "primary",
            rgb(0x222222).into(),
            "var(--ring)",
            "var(--ring)",
        );
        base.set_color("ring", rgb(0x111111).into());
        let mut top = Tokens::default();
        top.set_color("ring", rgb(0x444444).into());
        top.set_color_source("ring", Some("var(--primary)"), Some("var(--primary)"));
        let tokens = top.over(&base);
        assert_eq!(tokens.color("primary"), Some(rgb(0x222222).into()));
        assert_eq!(tokens.color("ring"), Some(rgb(0x444444).into()));
        assert_eq!(tokens.cyclic_sources(false).len(), 2);
        assert_eq!(tokens.cyclic_sources(true).len(), 2);
    }

    /// An appearance a layer does not write is the one under it, as
    /// written there: a `dark`-only override keeps the light color the
    /// tokens under it have, derived ones included.
    #[test]
    fn an_appearance_not_written_is_the_one_under() {
        let mut base = Tokens::default();
        base.set_color("primary", AdaptiveColor::rgb(0x0000ff, 0x000088));
        derived(
            &mut base,
            "ring",
            AdaptiveColor::rgb(0x0000ff, 0x000088),
            "var(--primary)",
            "var(--primary)",
        );
        base.set_color("brand", AdaptiveColor::rgb(0x00ff00, 0x008800));
        // Plain, given in `dark` only; the provisional light is another
        // layer's (the default theme's) and gives way.
        let mut top = Tokens::default();
        top.set_color("primary", AdaptiveColor::rgb(0x999999, 0xff0000));
        top.set_color_source("primary", None, Some("#ff0000"));
        let tokens = top.over(&base);
        assert_eq!(
            tokens.color("primary"),
            Some(AdaptiveColor::rgb(0x0000ff, 0xff0000))
        );
        assert_eq!(
            tokens.color("ring"),
            Some(AdaptiveColor::rgb(0x0000ff, 0xff0000))
        );
        // A `var()` in `dark` only: the light is the base's derivation,
        // which follows a light override.
        let mut top = Tokens::default();
        top.set_color("primary", rgb(0xff00ff).into());
        top.set_color_source("ring", None, Some("var(--brand)"));
        let tokens = top.over(&base);
        assert_eq!(
            tokens.color("ring"),
            Some(AdaptiveColor::rgb(0xff00ff, 0x008800))
        );
        // Laid under others, it stays per appearance.
        let mut light = Tokens::default();
        light.set_color("brand", rgb(0x123456).into());
        assert_eq!(
            light.over(&tokens).color("ring"),
            Some(AdaptiveColor::rgb(0xff00ff, 0x123456))
        );
        // Nothing under: the color it had there.
        let mut alone = Tokens::default();
        alone.set_color("x", AdaptiveColor::rgb(0x999999, 0xff0000));
        alone.set_color_source("x", None, Some("#ff0000"));
        assert_eq!(
            alone.over(&Tokens::default()).color("x"),
            Some(AdaptiveColor::rgb(0x999999, 0xff0000))
        );
    }

    /// A cycle is one appearance's: the other appearance works out as
    /// usual, a `dark`-only override in a cycle keeps the light under it,
    /// and colors naming each other in different appearances are no cycle.
    #[test]
    fn a_cycle_is_one_appearances() {
        let mut base = Tokens::default();
        base.set_color("primary", AdaptiveColor::rgb(0x0000ff, 0x000088));
        derived(
            &mut base,
            "ring",
            AdaptiveColor::rgb(0x0000ff, 0x000088),
            "var(--primary)",
            "var(--primary)",
        );
        // The host's `primary` names `ring` in `dark` only; its light the
        // default theme's, as read alone.
        let mut top = Tokens::default();
        top.set_color("primary", AdaptiveColor::rgb(0x999999, 0x999999));
        top.set_color_source("primary", None, Some("var(--ring)"));
        let tokens = top.over(&base);
        assert_eq!(tokens.cyclic_sources(false).len(), 0);
        assert_eq!(tokens.cyclic_sources(true).len(), 2);
        assert_eq!(
            tokens.color("primary"),
            Some(AdaptiveColor::rgb(0x0000ff, 0x999999))
        );
        assert_eq!(
            tokens.color("ring"),
            Some(AdaptiveColor::rgb(0x0000ff, 0x000088))
        );

        // `a`'s light names `b`, `b`'s dark names `a`: no cycle.
        let mut crossed = Tokens::default();
        derived(
            &mut crossed,
            "a",
            rgb(0x111111).into(),
            "var(--b)",
            "#ffffff",
        );
        derived(
            &mut crossed,
            "b",
            rgb(0x222222).into(),
            "#000000",
            "var(--a)",
        );
        let tokens = Tokens::default().over(&crossed);
        assert!(tokens.cyclic_sources(false).is_empty());
        assert!(tokens.cyclic_sources(true).is_empty());
        assert_eq!(
            tokens.color("a"),
            Some(AdaptiveColor::rgb(0x000000, 0xffffff))
        );
        assert_eq!(
            tokens.color("b"),
            Some(AdaptiveColor::rgb(0x000000, 0xffffff))
        );
        // ... even where an appearance with no color takes the other's.
        let mut odd = Tokens::default();
        derived(&mut odd, "a", rgb(0x111111).into(), "var(--b)", "12px");
        derived(&mut odd, "b", rgb(0x222222).into(), "12px", "var(--a)");
        let tokens = Tokens::default().over(&odd);
        assert_eq!(tokens.color("a"), Some(rgb(0x111111).into()));
        assert_eq!(tokens.color("b"), Some(rgb(0x222222).into()));
    }

    /// A number with a source: `value` what it is now, `written` as
    /// written.
    fn derived_number(tokens: &mut Tokens, name: &str, value: f32, written: &str) {
        tokens.set_number(name, value);
        tokens.set_number_source(name, written);
    }

    #[test]
    fn numbers_written_with_others_are_worked_out_again_over_and_under() {
        let mut base = Tokens::default();
        base.set_number("radius", 10.0);
        derived_number(&mut base, "radius-sm", 6.0, "calc(var(--radius) - 4px)");
        derived_number(&mut base, "button-radius", 6.0, "var(--radius-sm)");
        derived_number(
            &mut base,
            "edge",
            12.0,
            "clamp(4px, var(--radius) + 2px, 16px)",
        );
        base.set_number("app-gap", 12.0);
        let mut top = Tokens::default();
        top.set_number("radius", 6.0);
        // Names a number only `base` has: none of its own yet.
        top.set_number_source("card-gap", "calc(var(--app-gap) / 2)");
        assert!(!top.is_empty());

        let tokens = top.over(&base);
        assert_eq!(tokens.number("radius-sm"), Some(2.0));
        assert_eq!(tokens.number("button-radius"), Some(2.0));
        assert_eq!(tokens.number("edge"), Some(8.0));
        assert_eq!(tokens.number("card-gap"), Some(6.0));
        // Laid under others again, they still follow.
        let mut again = Tokens::default();
        again.set_number("radius", 20.0);
        again.set_number("app-gap", 30.0);
        let tokens = again.over(&tokens);
        assert_eq!(tokens.number("button-radius"), Some(16.0));
        assert_eq!(tokens.number("card-gap"), Some(15.0));

        // A plain number wins over a derivation, and stays plain under
        // others.
        let mut plain = Tokens::default();
        plain.set_number("radius-sm", 3.0);
        let tokens = plain.over(&base);
        assert_eq!(tokens.number("radius-sm"), Some(3.0));
        assert_eq!(tokens.number("button-radius"), Some(3.0));
        assert_eq!(top.over(&tokens).number("radius-sm"), Some(3.0));
        // `set_number` drops the source.
        let mut set = base.clone();
        set.set_number("radius-sm", 1.0);
        assert_eq!(top.over(&set).number("radius-sm"), Some(1.0));
    }

    #[test]
    fn a_number_naming_nothing_keeps_what_it_had() {
        let mut base = Tokens::default();
        base.set_color("primary", rgb(0x111111).into());
        derived_number(&mut base, "lost", 5.0, "calc(var(--gone) + 1px)");
        derived_number(&mut base, "fallback", 5.0, "var(--gone, 7px)");
        derived_number(&mut base, "colored", 5.0, "var(--primary, 7px)");
        derived_number(&mut base, "unread", 5.0, "calc(var(--radius) / 0)");
        base.set_number("radius", 2.0);
        let mut top = Tokens::default();
        top.set_number("radius", 4.0);
        // Naming nothing anywhere: no number.
        top.set_number_source("nowhere", "var(--nothing)");
        // A `var()` naming one of those takes its fallback.
        top.set_number_source("named", "var(--nowhere, 3px)");
        let tokens = top.over(&base);
        assert_eq!(tokens.number("lost"), Some(5.0));
        assert_eq!(tokens.number("fallback"), Some(7.0));
        // A color is no number, and has no fallback.
        assert_eq!(tokens.number("colored"), Some(5.0));
        assert_eq!(tokens.number("unread"), Some(5.0));
        assert_eq!(tokens.number("nowhere"), None);
        assert_eq!(tokens.number("named"), Some(3.0));
        assert_eq!(tokens.color("primary"), Some(rgb(0x111111).into()));
    }

    /// A number keeps the kind it is worked out to: a factor of factors
    /// is one, a length scaled is a length, a host's `set_number` is a
    /// length.
    #[test]
    fn numbers_worked_out_again_have_their_kind() {
        let mut base = Tokens::default();
        base.set_number("leading", 1.25);
        base.mark_unitless("leading");
        derived_number(
            &mut base,
            "line",
            1.25 / 0.875,
            "calc(var(--leading) / 0.875)",
        );
        base.mark_unitless("line");
        base.set_number("size", 14.0);
        derived_number(&mut base, "ratio", 2.0, "calc(var(--size) / 7px)");
        base.mark_unitless("ratio");
        derived_number(&mut base, "odd", 15.0, "calc(var(--size) + 1)");
        derived_number(&mut base, "odd-ratio", 1.0, "calc(var(--odd) / 15px)");

        let mut top = Tokens::default();
        top.set_number("leading", 1.5);
        top.mark_unitless("leading");
        top.set_number("size", 21.0);
        let tokens = top.over(&base);
        assert!(tokens.is_unitless("line"));
        assert_eq!(tokens.number("ratio"), Some(3.0));
        assert!(tokens.is_unitless("ratio"));
        // A kind the parts leave unknown is a length, and stays unknown
        // for what names it, as when read from a theme file.
        assert_eq!(tokens.number("odd"), Some(22.0));
        assert!(!tokens.is_unitless("odd"));
        assert!(!tokens.is_unitless("odd-ratio"));

        let mut length = Tokens::default();
        length.set_number("leading", 2.0);
        let tokens = length.over(&base);
        assert_eq!(tokens.number("line"), Some(2.0 / 0.875));
        assert!(!tokens.is_unitless("line"));
    }

    /// Numbers naming each other across layers keep the numbers they had,
    /// whichever the walk meets first, and what names them reads those.
    #[test]
    fn numbers_naming_each_other_across_layers_keep_theirs() {
        let mut base = Tokens::default();
        base.set_number("radius", 10.0);
        derived_number(&mut base, "radius-sm", 6.0, "calc(var(--radius) - 4px)");
        derived_number(&mut base, "button-radius", 6.0, "var(--radius-sm)");
        let mut top = Tokens::default();
        top.set_number_source("radius", "calc(var(--radius-sm) + 4px)");
        top.set_number_source("focus", "calc(var(--radius) * 2)");
        let tokens = top.over(&base);
        assert_eq!(tokens.cyclic_number_sources().len(), 2);
        assert_eq!(tokens.number("radius"), Some(10.0));
        assert_eq!(tokens.number("radius-sm"), Some(6.0));
        assert_eq!(tokens.number("button-radius"), Some(6.0));
        assert_eq!(tokens.number("focus"), Some(20.0));
        // A cycle only through a fallback is no cycle; meeting itself
        // there, it is none and keeps what it had.
        let mut loose = Tokens::default();
        derived_number(&mut loose, "a", 1.0, "var(--missing, var(--a))");
        let tokens = Tokens::default().over(&loose);
        assert!(tokens.cyclic_number_sources().is_empty());
        assert_eq!(tokens.number("a"), Some(1.0));
    }
}
