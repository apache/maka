//! Build-time checks of Tailwind classes: the static parts of `class` and
//! `classList` attributes are parsed with the core's own parser and theme,
//! and unknown classes are reported with their source position.

use std::path::{Path, PathBuf};

use nsh_core::tailwind::{Theme, parse};
use oxc::{
    ast::ast::{
        Expression, JSXAttribute, JSXAttributeName, JSXAttributeValue, LogicalOperator,
        ObjectPropertyKind, Program, PropertyKey, StringLiteral,
    },
    ast_visit::{Visit, walk},
    span::Span,
};

/// One unknown class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnknownClass {
    /// 1-based line and column.
    pub(crate) line: usize,
    pub(crate) column: usize,
    pub(crate) class: String,
}

/// The unknown classes in the JSX of `program`, parsed from `source` and not
/// changed since ([`crate::compile::compile_native`] checks the module it
/// parsed before compiling it).
pub(crate) fn check(program: &Program<'_>, source: &str, theme: &Theme) -> Vec<UnknownClass> {
    let mut v = Checker {
        source,
        theme,
        found: Vec::new(),
    };
    v.visit_program(program);
    v.found
}

/// [`check`] of `source` parsed on its own.
#[cfg(test)]
pub(crate) fn check_source(
    source: &str,
    source_type: oxc::span::SourceType,
    theme: &Theme,
) -> Vec<UnknownClass> {
    let allocator = oxc::allocator::Allocator::default();
    let parsed = oxc::parser::Parser::new(&allocator, source, source_type).parse();
    check(&parsed.program, source, theme)
}

/// An unknown class of an app's module ([`unknown_classes`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct UnknownClassAt {
    /// The module, relative to the app's directory, with `/` separators.
    pub file: String,
    /// 1-based line.
    pub line: usize,
    /// 1-based column.
    pub column: usize,
    /// The class as written.
    pub class: String,
}

/// The unknown classes of the TSX and JSX modules under `root` (the
/// entry's directory), checked against the theme of the app in `dir` (its
/// app directory), with paths relative to `dir`: what a build warns of,
/// for `nsh check`, which bundles nothing. Directories that are not the
/// app's code (`node_modules`, `target`, hidden ones such as `.nsh`,
/// another app's, with an `nsh.json` of its own) are skipped; a module
/// that does not parse is left to the type check.
pub fn unknown_classes(dir: &Path, root: &Path) -> Result<Vec<UnknownClassAt>, crate::BundleError> {
    Ok(check_jsx(dir, root, None)?.unknown_classes)
}

/// Static source diagnostics from one pass over the app's JSX files.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct JsxDiagnostics {
    /// Classes absent from the app's theme and Tailwind.
    pub unknown_classes: Vec<UnknownClassAt>,
    /// WGSL sources rejected by the shader compiler.
    pub invalid_shaders: Vec<crate::shaders::InvalidShaderAt>,
}

/// Checks the same files and theme as [`unknown_classes`]. Pass the core's
/// [`nsh_core::shader::Shader::compile`] with feature `shader` to also check
/// static shader sources without adding the compiler to other bundler users.
pub fn check_jsx(
    dir: &Path,
    root: &Path,
    compile: Option<nsh_core::shader::Compile>,
) -> Result<JsxDiagnostics, crate::BundleError> {
    let theme = crate::bundle::class_theme(dir)?;
    let mut files = Vec::new();
    jsx_files(root, &mut files);
    files.sort();
    let mut found = JsxDiagnostics::default();
    for path in files {
        let Ok(source) = crate::app_dir::read(&path) else {
            continue;
        };
        let Ok(source_type) = oxc::span::SourceType::from_path(&path) else {
            continue;
        };
        let allocator = oxc::allocator::Allocator::default();
        let parsed = oxc::parser::Parser::new(&allocator, &source, source_type).parse();
        if !parsed.diagnostics.is_empty() {
            continue;
        }
        let rel = path.strip_prefix(dir).unwrap_or(&path);
        let rel = rel.to_string_lossy().replace('\\', "/");
        for u in check(&parsed.program, &source, &theme) {
            found.unknown_classes.push(UnknownClassAt {
                file: rel.clone(),
                line: u.line,
                column: u.column,
                class: u.class,
            });
        }
        if let Some(compile) = compile {
            crate::shaders::check(&parsed.program, &rel, compile, &mut found.invalid_shaders);
        }
    }
    Ok(found)
}

/// [`unknown_classes`] as `path:line:column: unknown class` lines.
pub fn unknown_class_warnings(dir: &Path, root: &Path) -> Result<Vec<String>, crate::BundleError> {
    Ok(unknown_classes(dir, root)?
        .into_iter()
        .map(|u| {
            format!(
                "{}:{}:{}: unknown class `{}`",
                u.file, u.line, u.column, u.class
            )
        })
        .collect())
}

/// The `.tsx` and `.jsx` files under `dir`, but in `node_modules`,
/// `target`, hidden directories and directories with an `nsh.json` (other
/// apps). Symbolic links are not followed.
fn jsx_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if !name.starts_with('.')
                && !matches!(&*name, "node_modules" | "target")
                && !path.join("nsh.json").exists()
            {
                jsx_files(&path, out);
            }
        } else if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("tsx") || e.eq_ignore_ascii_case("jsx"))
        {
            out.push(path);
        }
    }
}

/// Yields `(byte_offset, token)` for each ASCII-whitespace-separated token in
/// `classes`, matching `str::split_ascii_whitespace`.
fn class_tokens(classes: &str) -> impl Iterator<Item = (usize, &str)> {
    let bytes = classes.as_bytes();
    let mut i = 0;
    std::iter::from_fn(move || {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if start == i {
            return None;
        }
        Some((start, &classes[start..i]))
    })
}

/// Returns `(content_offset, raw_content)` for a quoted string literal `span`
/// in `source`, stripping the opening quote and (when present) matching closing
/// quote without panicking on malformed or unterminated spans.
fn raw_string_inner(source: &str, span: Span) -> Option<(u32, &str)> {
    let full = source.get(span.start as usize..span.end as usize)?;
    let quote = full.as_bytes().first().copied()?;
    if !matches!(quote, b'"' | b'\'') {
        return None;
    }
    let after_open = &full[1..];
    let inner = after_open.strip_suffix(quote as char).unwrap_or(after_open);
    Some((span.start + 1, inner))
}

fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_hex4(bytes: &[u8], start: usize) -> Option<u32> {
    let mut value = 0u32;
    for i in 0..4 {
        let d = hex_digit(*bytes.get(start + i)?)?;
        value = (value << 4) | u32::from(d);
    }
    Some(value)
}

#[derive(Clone, Copy)]
enum EscapeMode {
    /// Decoded bytes match raw source bytes 1:1 (unescaped strings, JSX
    /// attribute string literals, identifiers).
    Verbatim,
    /// JS string literal (`"..."` or `'...'`) with backslash escapes.
    JsString { lone_surrogates: bool },
    /// JS template literal quasi (`` `...` ``) with backslash escapes and
    /// `\r\n`/`\r` line-ending normalization.
    Template { lone_surrogates: bool },
}

/// Maps byte offsets in an oxc-decoded JS string or template quasi back to byte
/// offsets in its raw source slice.
struct EscapeMapper<'a> {
    raw: &'a str,
    raw_pos: usize,
    dec_pos: usize,
    mode: EscapeMode,
}

impl<'a> EscapeMapper<'a> {
    fn new(raw: &'a str, mode: EscapeMode) -> Self {
        Self {
            raw,
            raw_pos: 0,
            dec_pos: 0,
            mode,
        }
    }

    /// Returns the byte offset in `self.raw` corresponding to `target_dec` in
    /// the decoded string. Callers typically query monotonically increasing
    /// offsets; non-monotonic queries reset to the start.
    fn raw_offset_for(&mut self, target_dec: usize) -> usize {
        if matches!(self.mode, EscapeMode::Verbatim) {
            return target_dec.min(self.raw.len());
        }
        if target_dec < self.dec_pos {
            self.raw_pos = 0;
            self.dec_pos = 0;
        }
        loop {
            if self.raw_pos >= self.raw.len() {
                return self.raw.len();
            }
            let unit_raw_start = self.raw_pos;
            let (unit_raw_len, unit_dec_len) = self.next_unit();
            if self.dec_pos == target_dec {
                // Skip zero-width line continuations (`\` + line terminator)
                // immediately preceding the token so diagnostics point at the
                // token rather than the trailing backslash on the prior line.
                if unit_dec_len == 0 {
                    self.raw_pos += unit_raw_len;
                    continue;
                }
                return unit_raw_start;
            }
            let next_dec = self.dec_pos + unit_dec_len;
            if next_dec > target_dec {
                return unit_raw_start;
            }
            self.raw_pos += unit_raw_len;
            self.dec_pos = next_dec;
        }
    }

    /// Consumes one source unit at `self.raw_pos` and returns
    /// `(raw_byte_len, decoded_byte_len)`, matching oxc's lexer rules.
    fn next_unit(&self) -> (usize, usize) {
        let rest = &self.raw[self.raw_pos..];
        let bytes = rest.as_bytes();
        let (in_template, lone_surrogates) = match self.mode {
            EscapeMode::Verbatim => unreachable!(),
            EscapeMode::JsString { lone_surrogates } => (false, lone_surrogates),
            EscapeMode::Template { lone_surrogates } => (true, lone_surrogates),
        };
        // In template literals, raw `\r\n` and lone `\r` both decode to `\n`.
        if in_template && bytes[0] == b'\r' {
            let raw_len = if bytes.get(1) == Some(&b'\n') { 2 } else { 1 };
            return (raw_len, 1);
        }
        if bytes[0] != b'\\' {
            let ch = rest.chars().next().expect("non-empty rest");
            let dec_len = decoded_char_len(ch, lone_surrogates);
            return (ch.len_utf8(), dec_len);
        }
        let Some(c) = rest[1..].chars().next() else {
            return (1, 0);
        };
        let char_end = 1 + c.len_utf8();
        match c {
            // Line continuation (`\` + LineTerminatorSequence): 0 decoded bytes.
            '\n' | '\u{2028}' | '\u{2029}' => (char_end, 0),
            '\r' => {
                let raw_len = if bytes.get(2) == Some(&b'\n') { 3 } else { 2 };
                (raw_len, 0)
            }
            // SingleEscapeCharacter
            '\'' | '"' | '\\' | 'b' | 'f' | 'n' | 'r' | 't' | 'v' => (2, 1),
            // HexEscapeSequence (`\xHH`)
            'x' => {
                if let (Some(h1), Some(h2)) = (
                    bytes.get(2).and_then(|&b| hex_digit(b)),
                    bytes.get(3).and_then(|&b| hex_digit(b)),
                ) {
                    (4, char::from((h1 << 4) | h2).len_utf8())
                } else if bytes.get(2).is_some_and(|&b| hex_digit(b).is_some()) {
                    (3, 0)
                } else {
                    (2, 0)
                }
            }
            // UnicodeEscapeSequence (`\u{...}`, `\uHHHH`, surrogate pairs)
            'u' => unicode_escape_unit(bytes, lone_surrogates),
            // `\0` not followed by a decimal digit
            '0' if !bytes.get(2).is_some_and(u8::is_ascii_digit) => (2, 1),
            // LegacyOctalEscapeSequence in non-template string literals
            '0'..='7' if !in_template => {
                let first = bytes[1] - b'0';
                let mut value = first;
                let mut raw_len = 2;
                if let Some(&b @ b'0'..=b'7') = bytes.get(2) {
                    value = value * 8 + (b - b'0');
                    raw_len = 3;
                    if first < 4
                        && let Some(&b @ b'0'..=b'7') = bytes.get(3)
                    {
                        value = value * 8 + (b - b'0');
                        raw_len = 4;
                    }
                }
                (raw_len, char::from(value).len_utf8())
            }
            '0' if in_template && bytes.get(2).is_some_and(u8::is_ascii_digit) => (3, 0),
            '1'..='9' if in_template => (2, 0),
            // Identity escape (including `\8`, `\9` and non-ASCII characters)
            other => (char_end, decoded_char_len(other, lone_surrogates)),
        }
    }
}

/// Decoded UTF-8 length of `ch` in oxc's string representation. When the literal
/// contains lone surrogates, oxc escapes U+FFFD itself as `\u{FFFD}fffd` (7 bytes).
fn decoded_char_len(ch: char, lone_surrogates: bool) -> usize {
    if lone_surrogates && ch == '\u{FFFD}' {
        7
    } else {
        ch.len_utf8()
    }
}

/// Decodes one `\u...` escape starting at `bytes[0..2] == b"\\u"`, returning
/// `(raw_byte_len, decoded_byte_len)`.
fn unicode_escape_unit(bytes: &[u8], lone_surrogates: bool) -> (usize, usize) {
    if bytes.get(2) == Some(&b'{') {
        let mut i = 3;
        let Some(first) = bytes.get(i).and_then(|&b| hex_digit(b)) else {
            return (i, 0);
        };
        let mut value = u32::from(first);
        i += 1;
        while let Some(d) = bytes.get(i).and_then(|&b| hex_digit(b)) {
            value = (value << 4) | u32::from(d);
            i += 1;
            if value > 0x0010_FFFF {
                return (i, 0);
            }
        }
        if bytes.get(i) != Some(&b'}') {
            return (i, 0);
        }
        i += 1;
        let dec_len = char::from_u32(value).map_or(7, |ch| decoded_char_len(ch, lone_surrogates));
        return (i, dec_len);
    }

    let Some(high) = parse_hex4(bytes, 2) else {
        let mut i = 2;
        while i < 6 && bytes.get(i).is_some_and(|&b| hex_digit(b).is_some()) {
            i += 1;
        }
        return (i, 0);
    };
    if let Some(ch) = char::from_u32(high) {
        return (6, decoded_char_len(ch, lone_surrogates));
    }
    // Surrogate pair `\uHHHH\uLLLL` decodes to a 4-byte astral UTF-8 character.
    if (0xD800..=0xDBFF).contains(&high)
        && bytes.get(6..8) == Some(b"\\u")
        && let Some(low) = parse_hex4(bytes, 8)
        && (0xDC00..=0xDFFF).contains(&low)
    {
        return (12, 4);
    }
    // Lone surrogates are encoded by oxc as `\u{FFFD}xxxx` (7 UTF-8 bytes).
    (6, 7)
}

struct Checker<'s> {
    source: &'s str,
    theme: &'s Theme,
    found: Vec<UnknownClass>,
}

impl Checker<'_> {
    /// Checks the classes of an unescaped string at byte `offset` of the source.
    fn classes(&mut self, classes: &str, offset: u32) {
        self.check_classes(classes, 0, classes, offset, EscapeMode::Verbatim);
    }

    /// Checks the classes of a JS string literal (`"..."` or `'...'`), mapping
    /// decoded offsets back through any escape sequences to source positions.
    fn js_string(&mut self, s: &StringLiteral<'_>) {
        let Some((offset, raw)) = raw_string_inner(self.source, s.span) else {
            return;
        };
        let mode = if raw == s.value.as_str() {
            EscapeMode::Verbatim
        } else {
            EscapeMode::JsString {
                lone_surrogates: s.lone_surrogates,
            }
        };
        self.check_classes(&s.value, 0, raw, offset, mode);
    }

    /// Checks `classes` (starting at byte offset `slice_start` within the full
    /// decoded literal whose raw source slice `raw` begins at `offset`).
    fn check_classes(
        &mut self,
        classes: &str,
        slice_start: usize,
        raw: &str,
        offset: u32,
        mode: EscapeMode,
    ) {
        let list = parse(self.theme, classes);
        if list.unknown().is_empty() {
            return;
        }
        let mut tokens = class_tokens(classes);
        let mut mapper = EscapeMapper::new(raw, mode);
        for unknown in list.unknown() {
            // `parse` records unknown classes in `split_ascii_whitespace` order.
            let at = tokens
                .find_map(|(start, token)| (token == &**unknown).then_some(start))
                .unwrap_or(0);
            let raw_at = mapper.raw_offset_for(slice_start + at) as u32;
            let (line, column) = crate::compile::position(self.source, offset + raw_at);
            self.found.push(UnknownClass {
                line,
                column,
                class: unknown.to_string(),
            });
        }
    }

    /// Strings an expression can evaluate to statically: literals, both
    /// branches of conditionals, both sides of `||` / `??` and the right
    /// side of `&&`, and the parts of templates.
    fn expression(&mut self, e: &Expression<'_>) {
        match e {
            Expression::StringLiteral(s) => self.js_string(s),
            Expression::TemplateLiteral(t) => {
                let last = t.quasis.len().saturating_sub(1);
                for (i, q) in t.quasis.iter().enumerate() {
                    // A class touching an interpolation is only part of a
                    // name (`bg-${color}-500`): skip it.
                    let Some(cooked) = &q.value.cooked else {
                        continue;
                    };
                    let cooked: &str = cooked;
                    let mut start = 0;
                    let mut end = cooked.len();
                    if i > 0 && !cooked.starts_with(char::is_whitespace) {
                        start = cooked.find(char::is_whitespace).unwrap_or(cooked.len());
                    }
                    if i < last && !cooked.ends_with(char::is_whitespace) {
                        end = cooked.rfind(char::is_whitespace).unwrap_or(0);
                    }
                    if start < end
                        && let Some(raw) =
                            self.source.get(q.span.start as usize..q.span.end as usize)
                    {
                        let mode = if raw == cooked {
                            EscapeMode::Verbatim
                        } else {
                            EscapeMode::Template {
                                lone_surrogates: q.lone_surrogates,
                            }
                        };
                        self.check_classes(&cooked[start..end], start, raw, q.span.start, mode);
                    }
                }
                for e in &t.expressions {
                    self.expression(e);
                }
            }
            Expression::ConditionalExpression(c) => {
                self.expression(&c.consequent);
                self.expression(&c.alternate);
            }
            Expression::LogicalExpression(l) => {
                if matches!(l.operator, LogicalOperator::Or | LogicalOperator::Coalesce) {
                    self.expression(&l.left);
                }
                self.expression(&l.right);
            }
            Expression::ParenthesizedExpression(p) => self.expression(&p.expression),
            _ => {}
        }
    }
}

impl<'a> Visit<'a> for Checker<'_> {
    fn visit_jsx_attribute(&mut self, attr: &JSXAttribute<'a>) {
        let JSXAttributeName::Identifier(name) = &attr.name else {
            return walk::walk_jsx_attribute(self, attr);
        };
        match (name.name.as_str(), &attr.value) {
            ("class" | "contentContainerClass", Some(JSXAttributeValue::StringLiteral(s))) => {
                if let Some((offset, _)) = raw_string_inner(self.source, s.span) {
                    self.classes(&s.value, offset);
                }
            }
            (
                "class" | "contentContainerClass",
                Some(JSXAttributeValue::ExpressionContainer(c)),
            ) => {
                if let Some(e) = c.expression.as_expression() {
                    self.expression(e);
                }
            }
            ("classList", Some(JSXAttributeValue::ExpressionContainer(c))) => {
                if let Some(Expression::ObjectExpression(o)) = c.expression.as_expression() {
                    for p in &o.properties {
                        if let ObjectPropertyKind::ObjectProperty(p) = p {
                            match &p.key {
                                PropertyKey::StringLiteral(s) => self.js_string(s),
                                PropertyKey::StaticIdentifier(i) => {
                                    self.classes(&i.name, i.span.start)
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        walk::walk_jsx_attribute(self, attr);
    }
}

#[cfg(test)]
mod tests {
    use oxc::span::SourceType;

    use super::*;

    #[test]
    fn reports_unknown_static_classes() {
        let source = r#"
import { Text, View } from "nsh";
export function A(p: { on: boolean }) {
  return (
    <View class="p-4 bg-blu-500">
      <Text class={p.on ? "text-white" : "txt-black"} classList={{ "opacity-50": p.on, nope: p.on }} />
      <View class={`flex ${p.on ? "gap-2" : ""} wat bg-${p.on}-500 x${p.on}`} />
    </View>
  );
}
"#;
        let found = check_source(source, SourceType::tsx(), &Theme::default());
        let names: Vec<&str> = found.iter().map(|u| u.class.as_str()).collect();
        assert_eq!(names, ["bg-blu-500", "txt-black", "nope", "wat"]);
        assert_eq!((found[0].line, found[0].column), (5, 22));
    }

    #[test]
    fn theme_tokens_are_classes() {
        let source = r#"<View class="bg-primary text-muted-foreground bg-chart-up rounded-(--radius-card)" />"#;
        let themed = |theme: nsh_base::Theme| {
            let mut tailwind = Theme::default();
            tailwind.set_tokens(theme.tokens());
            tailwind
        };
        let found = check_source(
            source,
            SourceType::tsx(),
            &themed(nsh_base::Theme::default()),
        );
        let names: Vec<&str> = found.iter().map(|u| u.class.as_str()).collect();
        assert_eq!(names, ["bg-chart-up", "rounded-(--radius-card)"]);
        // The app's own theme (`nsh.json` `"theme"`) adds its keys.
        let theme = nsh_base::Theme::from_json(
            r##"{ "cssVars": { "theme": { "radius-card": "10px" }, "light": { "chart-up": "#00ff00" } } }"##,
        )
        .unwrap();
        assert!(check_source(source, SourceType::tsx(), &themed(theme)).is_empty());
    }

    /// The classes #5123 found dropped without a message: arbitrary
    /// `max()` values and a bracketed `line-clamp` are unknown;
    /// `tint-muted-foreground` is a class (`tintColor`, which `<Image>` and
    /// navigation headers take; other elements ignore it).
    #[test]
    fn reports_classes_of_issue_5123() {
        let source = r#"<View>
  <Image class="tint-muted-foreground" />
  <View class="w-[max(120px,50%)] max-w-[max(200px,40%)]" />
  <Text class="line-clamp-[12]" />
</View>
"#;
        let mut theme = Theme::default();
        theme.set_tokens(&nsh_base::Theme::default().into_tokens());
        let found = check_source(source, SourceType::tsx(), &theme);
        let got: Vec<(&str, usize, usize)> = found
            .iter()
            .map(|u| (u.class.as_str(), u.line, u.column))
            .collect();
        assert_eq!(
            got,
            [
                ("w-[max(120px,50%)]", 3, 16),
                ("max-w-[max(200px,40%)]", 3, 35),
                ("line-clamp-[12]", 4, 16),
            ]
        );
    }

    #[test]
    fn app_warnings_cover_its_jsx_modules() {
        let dir = std::env::temp_dir().join(format!("nsh-app-classes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["src", "node_modules/x", ".nsh", "other"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let bad = "export const A = () => <View class=\"p-4 line-clamp-[12]\" />;\n";
        std::fs::write(
            dir.join("App.tsx"),
            "export const App = () => <View class=\"bg-primary nope\" />;\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/Row.jsx"), bad).unwrap();
        // Not the app's: skipped.
        std::fs::write(dir.join("node_modules/x/A.tsx"), bad).unwrap();
        std::fs::write(dir.join(".nsh/A.tsx"), bad).unwrap();
        // Another app's, with a theme of its own.
        std::fs::write(dir.join("other/nsh.json"), "{}").unwrap();
        std::fs::write(dir.join("other/App.tsx"), bad).unwrap();
        // Does not parse: the type check reports it.
        std::fs::write(dir.join("src/Broken.tsx"), "<View class=\"nope\"").unwrap();
        // The app's theme adds its tokens.
        std::fs::write(
            dir.join("nsh.json"),
            r##"{ "theme": { "cssVars": { "light": { "brand": "#ff0000" } } } }"##,
        )
        .unwrap();
        std::fs::write(dir.join("src/Brand.tsx"), "<View class=\"bg-brand\" />;\n").unwrap();
        let warnings = unknown_class_warnings(&dir, &dir).unwrap();
        // From the entry's directory, relative to the app's.
        assert_eq!(
            unknown_class_warnings(&dir, &dir.join("src")).unwrap(),
            ["src/Row.jsx:1:41: unknown class `line-clamp-[12]`"]
        );
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            warnings,
            [
                "App.tsx:1:50: unknown class `nope`",
                "src/Row.jsx:1:41: unknown class `line-clamp-[12]`",
            ]
        );
    }

    #[test]
    fn logical_expressions_check_left_for_or_and_coalesce() {
        let source = r#"
export function A(p: { on: boolean }) {
  return (
    <View>
      <View class={"bad-or-left" || "bad-or-right"} />
      <View class={"bad-coalesce-left" ?? "bad-coalesce-right"} />
      <View class={(p.on ? "bad-tern-or" : "") || "p-4"} />
      <View class={(p.on ? "bad-tern-null" : undefined) ?? "flex"} />
      <View class={("bad-paren-or") || "p-4"} />
      <View class={("bad-paren-null") ?? "p-4"} />
      <View class={"not-a-class" && "p-4"} />
      <View class={(p.on ? "ignored-left" : "") && "bad-and-right"} />
    </View>
  );
}
"#;
        let found = check_source(source, SourceType::tsx(), &Theme::default());
        let names: Vec<&str> = found.iter().map(|u| u.class.as_str()).collect();
        assert_eq!(
            names,
            [
                "bad-or-left",
                "bad-or-right",
                "bad-coalesce-left",
                "bad-coalesce-right",
                "bad-tern-or",
                "bad-tern-null",
                "bad-paren-or",
                "bad-paren-null",
                "bad-and-right",
            ]
        );
    }

    #[test]
    fn unknown_class_columns_match_whole_tokens() {
        let source = r#"
<View>
  <View class="bg-red-500 bg-red" />
  <Text class="text-lg text" />
  <View class="bg-red-500 bg-red p-4 bg-red" />
</View>
"#;
        let found = check_source(source, SourceType::tsx(), &Theme::default());
        let got: Vec<(&str, usize, usize)> = found
            .iter()
            .map(|u| (u.class.as_str(), u.line, u.column))
            .collect();
        assert_eq!(
            got,
            [
                ("bg-red", 3, 27),
                ("text", 4, 24),
                ("bg-red", 5, 27),
                ("bg-red", 5, 38),
            ]
        );
    }

    #[test]
    fn template_literal_multibyte_whitespace_before_interpolation() {
        let source = concat!(
            "\n",
            "<View>\n",
            "  <View class={`bad-cls\u{3000}bg-${x}`} />\n",
            "  <View class={`p-4 bad-nbsp\u{00A0}bg-${x}`} />\n",
            "  <View class={`\u{3000}bg-${x}`} />\n",
            "  <View class={`bg-${x}-500\u{3000}bg-${y}`} />\n",
            "  <View class={`bg-${x}-\u{00E9} bad-after`} />\n",
            "</View>\n",
        );
        let found = check_source(source, SourceType::tsx(), &Theme::default());
        let got: Vec<(&str, usize, usize)> = found
            .iter()
            .map(|u| (u.class.as_str(), u.line, u.column))
            .collect();
        assert_eq!(
            got,
            [
                ("bad-cls", 3, 17),
                ("bad-nbsp", 4, 21),
                ("bad-after", 7, 27),
            ]
        );
    }

    #[test]
    fn escaped_string_with_multibyte_char_does_not_panic() {
        let source = r#"<View class={"\t\t日 bad"} />"#;
        let found = check_source(source, SourceType::tsx(), &Theme::default());
        let got: Vec<(&str, usize, usize)> = found
            .iter()
            .map(|u| (u.class.as_str(), u.line, u.column))
            .collect();
        assert_eq!(got, [("日", 1, 19), ("bad", 1, 21)]);
    }

    #[test]
    fn escaped_js_strings_and_class_list_report_source_positions() {
        let source = concat!(
            "<View>\n",
            "  <View class={\"p-4\\nbad-cls\"} />\n",
            "  <View classList={{ \"p-4\\tbad-cls\": true }} />\n",
            "  <View classList={{ '\\t\\t日 bad': true }} />\n",
            "  <View class={\"p-4\\u0020bad-u4\"} />\n",
            "  <View class={\"p-4\\u{20}bad-u6\"} />\n",
            "  <View class={\"p-4\\u{000020}bad-u0\"} />\n",
            "  <View class={\"p-4\\x20bad-hex\"} />\n",
            "  <View class={\"\\xA0\\xA0日 bad-nb\"} />\n",
            "  <View class={\"p-4\\40bad-oct\"} />\n",
            "  <View class={\"\\200\\200日 bad-oct2\"} />\n",
            "  <View class={\"\\uD83D\\uDE00 bad-sp\"} />\n",
            "  <View class={\"\\uD800 bad-ls\"} />\n",
            "  <View class={\"\u{FFFD}\\uD800 bad-fffd\"} />\n",
            "  <View class={\"\\\"\\'\\\\\\a\\日 bad-id\"} />\n",
            "  <View class={\"p-4 \\u0062ad-esc\\tbad-dup\\tbad-dup\"} />\n",
            "  <View class={\"p-4 \\\n",
            "bad-cont\"} />\n",
            "  <View class={\"p-4 \\\r\n",
            "bad-crlf-cont\"} />\n",
            "  <View contentContainerClass={\"p-4\\rbad-cc\"} />\n",
            "</View>\n",
        );
        let found = check_source(source, SourceType::tsx(), &Theme::default());
        let got: Vec<(&str, usize, usize)> = found
            .iter()
            .map(|u| (u.class.as_str(), u.line, u.column))
            .collect();
        assert_eq!(
            got,
            [
                ("bad-cls", 2, 22),
                ("bad-cls", 3, 28),
                ("日", 4, 27),
                ("bad", 4, 29),
                ("bad-u4", 5, 26),
                ("bad-u6", 6, 26),
                ("bad-u0", 7, 30),
                ("bad-hex", 8, 24),
                ("\u{a0}\u{a0}日", 9, 17),
                ("bad-nb", 9, 27),
                ("bad-oct", 10, 23),
                ("\u{80}\u{80}日", 11, 17),
                ("bad-oct2", 11, 27),
                ("😀", 12, 17),
                ("bad-sp", 12, 30),
                ("\u{fffd}d800", 13, 17),
                ("bad-ls", 13, 24),
                ("\u{fffd}fffd\u{fffd}d800", 14, 17),
                ("bad-fffd", 14, 25),
                ("\"'\\a日", 15, 17),
                ("bad-id", 15, 28),
                ("bad-esc", 16, 21),
                ("bad-dup", 16, 35),
                ("bad-dup", 16, 44),
                ("bad-cont", 18, 1),
                ("bad-crlf-cont", 20, 1),
                ("bad-cc", 21, 38),
            ]
        );
    }

    #[test]
    fn jsx_string_literals_do_not_unescape_backslashes() {
        let source = concat!(
            "<View>\n",
            "  <View class=\"p-4\\t日 bad\" />\n",
            "  <View class=\"p-4&#x20;bad-ent\" />\n",
            "</View>\n",
        );
        let found = check_source(source, SourceType::tsx(), &Theme::default());
        let got: Vec<(&str, usize, usize)> = found
            .iter()
            .map(|u| (u.class.as_str(), u.line, u.column))
            .collect();
        assert_eq!(
            got,
            [
                ("p-4\\t日", 2, 16),
                ("bad", 2, 23),
                ("p-4&#x20;bad-ent", 3, 16),
            ]
        );
    }

    #[test]
    fn template_literal_escapes_and_crlf_map_to_source_positions() {
        let source = concat!(
            "<View>\n",
            "  <View class={`\\t\\t日 bad`} />\n",
            "  <View class={`p-4\\nbad-tpl`} />\n",
            "  <View class={`bg-${x}\\u0020bad-after`} />\n",
            "  <View class={`p-4\r\n\r\n日 bad-crlf`} />\n",
            "</View>\n",
        );
        let found = check_source(source, SourceType::tsx(), &Theme::default());
        let got: Vec<(&str, usize, usize)> = found
            .iter()
            .map(|u| (u.class.as_str(), u.line, u.column))
            .collect();
        assert_eq!(
            got,
            [
                ("日", 2, 21),
                ("bad", 2, 23),
                ("bad-tpl", 3, 22),
                ("bad-after", 4, 30),
                ("日", 7, 1),
                ("bad-crlf", 7, 3),
            ]
        );
    }

    #[test]
    fn compiling_a_module_checks_its_classes_as_written() {
        use crate::compile::{Instrumentation, NativeModules, compile_native};
        let source = "import { View } from \"nsh\";\nexport function App() {\n  return <View class=\"p-4 bg-blu-500\" />;\n}\n";
        let compile = |classes: Option<&Theme>| {
            compile_native(
                std::path::Path::new("App.tsx"),
                SourceType::tsx(),
                source,
                None,
                // The hot transform changes the program after the check.
                Instrumentation::Build {
                    hot_key: Some("App.tsx"),
                },
                Some("App.tsx"),
                &NativeModules::default(),
                classes,
            )
            .unwrap()
        };
        let compiled = compile(Some(&Theme::default()));
        assert_eq!(
            compiled.unknown_classes,
            check_source(source, SourceType::tsx(), &Theme::default())
        );
        let found: Vec<(&str, usize, usize)> = compiled
            .unknown_classes
            .iter()
            .map(|u| (u.class.as_str(), u.line, u.column))
            .collect();
        assert_eq!(found, [("bg-blu-500", 3, 27)]);
        assert!(compile(None).unknown_classes.is_empty());
    }

    /// Checking the classes of the gallery's TSX modules (and its UI set's):
    /// on a parse of its own, as the bundler did, and on the parse that
    /// compiles the module. Run with
    /// `cargo test --release -p nsh-bundler --lib classes::tests::bench_class_check_parses -- --ignored --nocapture`.
    #[test]
    #[ignore = "measures the gallery's modules"]
    fn bench_class_check_parses() {
        use std::{
            path::{Path, PathBuf},
            time::Instant,
        };

        use crate::compile::{Instrumentation, NativeModules, compile_native};

        fn tsx(dir: &Path, out: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default();
                if path.is_dir() {
                    if !matches!(name, "node_modules" | ".nsh" | "target") {
                        tsx(&path, out);
                    }
                } else if path.extension().is_some_and(|e| e == "tsx") {
                    out.push(path);
                }
            }
        }
        let mut files = Vec::new();
        for dir in ["../../examples/gallery", "../../examples/nsh-gallery-ui"] {
            tsx(Path::new(dir), &mut files);
        }
        let sources: Vec<(PathBuf, String)> = files
            .into_iter()
            .map(|path| {
                let source = std::fs::read_to_string(&path).unwrap();
                (path, source)
            })
            .collect();
        let modules = NativeModules::new(&[nsh_base::registry().into()]);
        let theme = Theme::default();
        let compile = |path: &Path, source: &str, classes: Option<&Theme>| {
            compile_native(
                path,
                SourceType::tsx(),
                source,
                None,
                Instrumentation::Build { hot_key: None },
                Some("App.tsx"),
                &modules,
                classes,
            )
        };
        for run in 0..3 {
            let start = Instant::now();
            let mut twice = Vec::new();
            for (path, source) in &sources {
                let found = check_source(source, SourceType::tsx(), &theme);
                if compile(path, source, None).is_ok() {
                    twice.push(found);
                }
            }
            let parsed_twice = start.elapsed();
            let start = Instant::now();
            let mut once = Vec::new();
            for (path, source) in &sources {
                if let Ok(compiled) = compile(path, source, Some(&theme)) {
                    once.push(compiled.unknown_classes);
                }
            }
            let parsed_once = start.elapsed();
            assert_eq!(twice, once);
            eprintln!(
                "run {run}: {} modules ({} compiled), parsed twice {parsed_twice:?}, once {parsed_once:?}",
                sources.len(),
                once.len()
            );
        }
    }
}
