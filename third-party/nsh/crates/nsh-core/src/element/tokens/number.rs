//! Number tokens' values as CSS writes them: lengths in `px` or `rem`,
//! unitless numbers, `var()`, `calc()`, `min()`, `max()` and `clamp()`.
//! The UI sets that read theme files read numbers with
//! [`resolve_number_vars`], and [`super::Tokens::over`] works out again
//! with it the numbers written with others, so both read them alike.

use super::Tokens;

/// Points per `rem`, as Tailwind's theme has them.
const REM: f32 = 16.0;

/// The deepest nesting of variable lookups, `var()` fallbacks, `calc()`
/// and parenthesized sub-expressions a number token is read through:
/// deeper, it is no number. Also the most color functions a `color-mix()`
/// nests, itself included: deeper, it is no color.
#[doc(hidden)]
pub const MAX_EXPR_DEPTH: usize = 64;

/// What a number token is: a length (written in `px` or `rem`), a unitless
/// number (`1.4286`), or, when its parts mix them as CSS would refuse
/// (`calc(4px + 1)`), unknown, which is kept as a length, as every number
/// was before tokens had kinds.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NumberKind {
    /// Written in `px` or `rem`.
    #[default]
    Length,
    /// Written without a unit.
    Unitless,
    /// Mixing the two as CSS would refuse.
    Unknown,
}

impl NumberKind {
    /// The kind of `a + b`, `a - b` and of a comparison's arguments: the
    /// same kind in, that kind out.
    fn same(self, other: NumberKind) -> NumberKind {
        if self == other {
            self
        } else {
            NumberKind::Unknown
        }
    }

    /// The kind of `a * b`, or of `a / b` (`divide`), as CSS's typed
    /// arithmetic has it: a length scaled by a number stays a length, a
    /// length divided by one is a number.
    fn times(self, other: NumberKind, divide: bool) -> NumberKind {
        match (self, other) {
            (NumberKind::Unitless, NumberKind::Unitless) => NumberKind::Unitless,
            (NumberKind::Length, NumberKind::Unitless) => NumberKind::Length,
            (NumberKind::Unitless, NumberKind::Length) if !divide => NumberKind::Length,
            (NumberKind::Length, NumberKind::Length) if divide => NumberKind::Unitless,
            _ => NumberKind::Unknown,
        }
    }
}

/// A number token's value in points (or bare, when unitless), and its
/// kind.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct TokenNumber {
    /// In points, or bare when unitless.
    pub value: f32,
    /// What it is.
    pub kind: NumberKind,
}

impl TokenNumber {
    /// A number of kind `kind`.
    pub fn new(value: f32, kind: NumberKind) -> Self {
        Self { value, kind }
    }

    /// `tokens`' number `name`: unitless when it was written so, else a
    /// length (a Rust host's `set_number`).
    pub fn of(tokens: &Tokens, name: &str) -> Option<Self> {
        let kind = if tokens.is_unitless(name) {
            NumberKind::Unitless
        } else {
            NumberKind::Length
        };
        tokens.number(name).map(|n| Self::new(n, kind))
    }
}

/// The number CSS value `value` (token `name`'s) is, read at nesting
/// `depth`: each `var(--x)` in it what `var` gives for `x` at the nesting
/// it is met at, `Some(Some(n))` a number, `Some(None)` a token that is
/// no number (the `var()` is none), `None` no token (its fallback, if
/// any). `None`: it is no number. `Err`: a `var()` that does not read, or
/// what `var` returns. For the UI sets that read theme files.
#[doc(hidden)]
pub fn resolve_number_vars(
    name: &str,
    value: &str,
    depth: usize,
    mut var: impl FnMut(&str, usize) -> Result<Option<Option<TokenNumber>>, String>,
) -> Result<Option<TokenNumber>, String> {
    NumberParser {
        name,
        input: value,
        pos: 0,
        var: &mut var,
        depth,
    }
    .parse_value()
}

/// Whether `c` is a CSS identifier character (matching CSS Syntax Level 3).
fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_') || !c.is_ascii()
}

/// Finds the first ASCII case-insensitive standalone `var(` in `s` (not
/// preceded by an identifier character or backslash, so `foo-var(...)` stays
/// untouched). For the UI sets that read theme files.
#[doc(hidden)]
pub fn find_var_open(s: &str) -> Option<usize> {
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
/// including the closing `)`; `name` is the token whose value it is, for
/// the error. For the UI sets that read theme files.
#[doc(hidden)]
pub fn parse_var_call<'a>(
    name: &str,
    after_open: &'a str,
) -> Result<(&'a str, Option<&'a str>, usize), String> {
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
        .ok_or_else(|| format!("`{name}`: unclosed var()"))?;
    let args = &after_open[..end];
    let (raw_var, fallback) = match args.split_once(',') {
        Some((v, f)) => (v.trim(), Some(f.trim())),
        None => (args.trim(), None),
    };
    let Some(var) = raw_var
        .strip_prefix("--")
        .filter(|v| !v.is_empty() && v.chars().all(is_ident_char))
    else {
        return Err(format!("`{name}`: var() names no `--` variable"));
    };
    Ok((var, fallback, end + 1))
}

/// The names `value` reads with `var()`, but in their fallbacks.
pub(super) fn var_names(value: &str) -> Vec<&str> {
    let mut names = Vec::new();
    let mut rest = value;
    while let Some(start) = find_var_open(rest) {
        let after_open = &rest[start + "var(".len()..];
        let Ok((var, _, consumed)) = parse_var_call("", after_open) else {
            break;
        };
        names.push(var);
        rest = &after_open[consumed..];
    }
    names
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

/// Reads one number token's value, `var()`s through `var`.
struct NumberParser<'a, 'v, F> {
    name: &'a str,
    input: &'a str,
    pos: usize,
    var: &'v mut F,
    depth: usize,
}

impl<'a, F> NumberParser<'a, '_, F>
where
    F: FnMut(&str, usize) -> Result<Option<Option<TokenNumber>>, String>,
{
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
    fn parse_value(&mut self) -> Result<Option<TokenNumber>, String> {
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

    fn parse_group(&mut self, open_len: usize) -> Result<Option<TokenNumber>, String> {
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

    fn parse_add_sub(&mut self) -> Result<Option<TokenNumber>, String> {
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
            acc = TokenNumber::new(next, acc.kind.same(rhs.kind));
        }
        Ok(Some(acc))
    }

    fn parse_mul_div(&mut self) -> Result<Option<TokenNumber>, String> {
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
            acc = TokenNumber::new(next, acc.kind.times(rhs.kind, op == b'/'));
        }
        Ok(Some(acc))
    }

    fn parse_primary(&mut self) -> Result<Option<TokenNumber>, String> {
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
    fn parse_comparison(&mut self, function: Comparison) -> Result<Option<TokenNumber>, String> {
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
        let Some(kind) = args.iter().map(|a| a.kind).reduce(NumberKind::same) else {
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
        .map(|value| TokenNumber::new(value, kind)))
    }

    /// The comma-separated `calc()` sums up to and including the closing
    /// `)`.
    fn parse_arguments(&mut self) -> Result<Option<Vec<TokenNumber>>, String> {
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

    fn parse_var(&mut self) -> Result<Option<TokenNumber>, String> {
        self.pos += "var(".len();
        let (var, fallback, consumed) = parse_var_call(self.name, self.rest())?;
        self.pos += consumed;
        // Only a name no token has takes the fallback.
        if let Some(named) = (self.var)(var, self.depth)? {
            return Ok(named);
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
            var: &mut *self.var,
            depth: self.depth + 1,
        }
        .parse_value()
    }

    fn parse_signed_literal(&mut self) -> Option<TokenNumber> {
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
            TokenNumber::new(-n.value, n.kind)
        } else {
            n
        })
    }

    fn parse_unsigned_literal(&mut self) -> Option<TokenNumber> {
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
            (1.0, NumberKind::Unitless)
        } else if unit.eq_ignore_ascii_case("px") {
            (1.0, NumberKind::Length)
        } else if unit.eq_ignore_ascii_case("rem") {
            (REM, NumberKind::Length)
        } else {
            return None;
        };
        let value = number * scale;
        if !value.is_finite() {
            return None;
        }
        self.pos = i;
        Some(TokenNumber::new(value, kind))
    }
}
