//! Build-time checks of Tailwind classes: the static parts of `class` and
//! `classList` attributes are parsed with the core's own parser and theme,
//! and unknown classes are reported with their source position.

use std::path::{Path, PathBuf};

use nsh_core::tailwind::{Theme, parse};
use oxc::{
    ast::ast::{
        Expression, JSXAttribute, JSXAttributeName, JSXAttributeValue, LogicalOperator,
        ObjectPropertyKind, Program, PropertyKey,
    },
    ast_visit::{Visit, walk},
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
    let theme = crate::bundle::class_theme(dir)?;
    let mut files = Vec::new();
    jsx_files(root, &mut files);
    files.sort();
    let mut found = Vec::new();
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
            found.push(UnknownClassAt {
                file: rel.clone(),
                line: u.line,
                column: u.column,
                class: u.class,
            });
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

struct Checker<'s> {
    source: &'s str,
    theme: &'s Theme,
    found: Vec<UnknownClass>,
}

impl Checker<'_> {
    /// Checks the classes of the string at byte `offset` of the source.
    fn classes(&mut self, classes: &str, offset: u32) {
        let list = parse(self.theme, classes);
        let mut tokens = class_tokens(classes);
        for unknown in list.unknown() {
            // `parse` records unknown classes in `split_ascii_whitespace` order.
            let at = tokens
                .find_map(|(start, token)| (token == &**unknown).then_some(start))
                .unwrap_or(0) as u32;
            let (line, column) = crate::compile::position(self.source, offset + at);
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
            Expression::StringLiteral(s) => self.classes(&s.value, s.span.start + 1),
            Expression::TemplateLiteral(t) => {
                let last = t.quasis.len().saturating_sub(1);
                for (i, q) in t.quasis.iter().enumerate() {
                    // A class touching an interpolation is only part of a
                    // name (`bg-${color}-500`): skip it.
                    let raw: &str = &q.value.raw;
                    let mut start = 0;
                    let mut end = raw.len();
                    if i > 0 && !raw.starts_with(char::is_whitespace) {
                        start = raw.find(char::is_whitespace).unwrap_or(raw.len());
                    }
                    if i < last && !raw.ends_with(char::is_whitespace) {
                        end = raw.rfind(char::is_whitespace).unwrap_or(0);
                    }
                    if start < end {
                        self.classes(&raw[start..end], q.span.start + start as u32);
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
                self.classes(&s.value, s.span.start + 1);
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
                                PropertyKey::StringLiteral(s) => {
                                    self.classes(&s.value, s.span.start + 1)
                                }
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
