//! One module to the JS the runtime runs: TypeScript removed and the JSX
//! compiled by nsh's compiler ([`crate::jsx`]) in one oxc pass. The bundler
//! runs it on every module; without feature `bundle` it is all there is
//! ([`crate::compile_module`], e.g. for the website's playground in
//! WebAssembly, where rolldown does not build).

use std::path::Path;

use nsh_core::element::description::{ExportKind, SetDescription};
use oxc::{
    allocator::Allocator,
    codegen::{Codegen, CodegenOptions},
    parser::Parser,
    semantic::SemanticBuilder,
    span::SourceType,
    transformer::{JsxOptions, TransformOptions, Transformer},
};
use oxc_sourcemap::SourceMap;

/// What the bundler knows of the native modules a host serves: nsh's own,
/// the runtime's registries and the UI sets (`BundleOptions::ui_sets`).
#[derive(Debug, Default)]
pub(crate) struct NativeModules {
    specifiers: std::collections::BTreeSet<String>,
    /// The names each module exports, to check named imports against
    /// (empty without feature `bundle`: nothing is checked).
    exports: std::collections::BTreeMap<String, Vec<String>>,
    /// The runtime's and the UI sets' components (export, module), for
    /// hints about tags.
    pub(crate) components: Vec<(String, String)>,
}

impl NativeModules {
    pub(crate) fn new(ui_sets: &[SetDescription]) -> Self {
        let mut out = Self {
            specifiers: nsh_core::js::NATIVE_MODULES
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            ..Self::default()
        };
        for name in nsh_core::js::STANDARD_MODULES {
            out.specifiers.insert((*name).to_owned());
        }
        for r in nsh_core::runtime::registries() {
            if let Some(spec) = r.specifier() {
                out.specifiers.insert(spec.to_owned());
                out.components.extend(
                    r.specs()
                        .iter()
                        .map(|c| (c.export.clone(), spec.to_owned())),
                );
            }
        }
        for set in ui_sets {
            out.specifiers.insert(set.specifier.clone());
            out.components.extend(
                set.exports_of(ExportKind::Component)
                    .map(|export| (export.to_owned(), set.specifier.clone())),
            );
        }
        #[cfg(feature = "bundle")]
        for spec in &out.specifiers {
            if let Some(names) = nsh_js::native_module_exports(spec, ui_sets) {
                out.exports.insert(spec.clone(), names);
            }
        }
        out
    }

    /// Whether `code` spells in quotes a native module whose exports are
    /// known, as an import or a re-export of one does.
    #[cfg(feature = "bundle")]
    fn named_in(&self, code: &str) -> bool {
        self.exports.keys().any(|module| {
            code.match_indices(module.as_str()).any(|(at, _)| {
                let quote = |c: Option<u8>| matches!(c, Some(b'"' | b'\'' | b'`'));
                quote(at.checked_sub(1).map(|i| code.as_bytes()[i]))
                    && quote(code.as_bytes().get(at + module.len()).copied())
            })
        })
    }

    /// Whether `spec` is a native module.
    #[cfg(feature = "bundle")]
    pub(crate) fn contains(&self, spec: &str) -> bool {
        self.specifiers.contains(spec)
    }

    /// nsh's modules apps import (`nsh`, `nsh/base`, ...), sorted: the
    /// native modules named `nsh` or `nsh/…` (`nsh:rt`, compiled JSX's, is
    /// not one).
    #[cfg(feature = "bundle")]
    pub(crate) fn nsh(&self) -> impl Iterator<Item = &str> {
        self.specifiers
            .iter()
            .map(String::as_str)
            .filter(|s| *s == "nsh" || s.starts_with("nsh/"))
    }
}

/// A module compiled by [`compile_native`].
pub(crate) struct Compiled {
    pub(crate) code: String,
    /// What bundling keeps (`compile_module` returns the code alone).
    #[cfg_attr(not(feature = "bundle"), expect(dead_code))]
    pub(crate) map: SourceMap<'static>,
    /// Components taking their props apart ([`crate::props`]), to warn of.
    pub(crate) destructured: Vec<crate::props::DestructuredProps>,
    /// The unknown classes of its JSX ([`crate::classes`]), when compiled with
    /// a theme to check them against.
    #[cfg(feature = "bundle")]
    pub(crate) unknown_classes: Vec<crate::classes::UnknownClass>,
}

pub(crate) enum Instrumentation<'a> {
    Build {
        hot_key: Option<&'a str>,
    },
    #[cfg(feature = "bundle")]
    Coverage {
        module: &'a str,
        points: &'a mut Vec<nsh_js::CoveragePoint>,
        allow_top_level_return: bool,
    },
}

/// TSX -> JS with nsh's JSX compiler ([`crate::jsx`]), TypeScript removed
/// in the same pass; `prologue` runs first. With `meta_path` (the module's
/// path in the app) its `import.meta.url` is its own. Errors are rendered
/// with a code frame.
/// With `classes` (the app's theme) the classes of its JSX are checked
/// ([`crate::classes`]) on the program as parsed: a module is parsed once.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_native(
    path: &Path,
    source_type: SourceType,
    source: &str,
    prologue: Option<&str>,
    instrumentation: Instrumentation<'_>,
    meta_path: Option<&str>,
    modules: &NativeModules,
    #[cfg_attr(not(feature = "bundle"), expect(unused_variables))] classes: Option<
        &nsh_core::tailwind::Theme,
    >,
) -> Result<Compiled, String> {
    let allocator = Allocator::default();
    let parser = Parser::new(&allocator, source, source_type);
    #[cfg(feature = "bundle")]
    let parser = if matches!(
        instrumentation,
        Instrumentation::Coverage {
            allow_top_level_return: true,
            ..
        }
    ) {
        parser.with_options(oxc::parser::ParseOptions {
            allow_return_outside_function: true,
            ..Default::default()
        })
    } else {
        parser
    };
    let parsed = parser.parse();
    if let Some(err) = parsed.diagnostics.into_iter().next() {
        return Err(err.render_with_source_code(source.to_owned()));
    }
    let mut program = parsed.program;
    let destructured = crate::props::check(&program, source);
    // On the source as written: the hot transform and the JSX compiler
    // change the program next.
    #[cfg(feature = "bundle")]
    let unknown_classes = classes.map_or_else(Vec::new, |theme| {
        crate::classes::check(&program, source, theme)
    });
    #[cfg(feature = "bundle")]
    let original = matches!(instrumentation, Instrumentation::Coverage { .. })
        .then(|| crate::coverage::OriginalSpans::of(&program));
    // The TypeScript transform needs enum members evaluated to compile an
    // `enum` (it panics without them).
    let scoping = SemanticBuilder::new()
        .with_enum_eval(true)
        .build(&program)
        .semantic
        .into_scoping();
    let options = TransformOptions {
        jsx: JsxOptions::disable(),
        // Imports are elided once the JSX is compiled
        // (`elide_unused_imports`): only `import type` goes here.
        typescript: oxc::transformer::TypeScriptOptions {
            only_remove_type_imports: true,
            ..Default::default()
        },
        ..TransformOptions::default()
    };
    let ret =
        Transformer::new(&allocator, path, &options).build_with_scoping(scoping, &mut program);
    if let Some(err) = ret.diagnostics.into_iter().next() {
        return Err(err.render_with_source_code(source.to_owned()));
    }
    match instrumentation {
        Instrumentation::Build { hot_key: None } => {}
        Instrumentation::Build { hot_key: Some(key) } => {
            // Before the JSX goes: components are the functions with JSX.
            crate::hot::transform(&allocator, &mut program, source, key);
            // Rolldown's CommonJS output has no top-level await.
            crate::hot::defer_awaits(&allocator, &mut program);
        }
        #[cfg(feature = "bundle")]
        Instrumentation::Coverage { module, points, .. } => {
            *points = crate::coverage::instrument(
                &allocator,
                &mut program,
                source,
                module,
                &ret.scoping,
                &original.expect("source spans for coverage"),
            );
        }
    }
    crate::jsx::transform(
        &allocator,
        &mut program,
        &ret.scoping,
        source,
        prologue,
        meta_path,
        modules,
    )?;
    // The scopes once TypeScript and JSX are compiled, for checking imports.
    let scoping = SemanticBuilder::new()
        .build(&program)
        .semantic
        .into_scoping();
    if let Some(err) = check_named_imports(&program, &scoping, modules) {
        return Err(err.render_with_source_code(source.to_owned()));
    }
    // Plain JS keeps imports that may be present for their side effects.
    if source_type.is_typescript() || source_type.is_jsx() {
        elide_unused_imports(&mut program, &scoping);
    }
    let out = Codegen::new()
        .with_options(CodegenOptions {
            source_map_path: Some(path.to_path_buf()),
            ..CodegenOptions::default()
        })
        .build(&program);
    Ok(Compiled {
        code: out.code,
        map: out.map.expect("source map requested").into_owned(),
        destructured,
        #[cfg(feature = "bundle")]
        unknown_classes,
    })
}

/// 1-based line and column (in characters) of byte `offset` of `source`.
pub(crate) fn position(source: &str, offset: u32) -> (usize, usize) {
    let before = &source[..source.floor_char_boundary(offset as usize)];
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    (line, column)
}

/// Checks the named imports and re-exports of native modules in a module
/// the bundler compiles without [`compile_native`] (TypeScript or JS without
/// JSX), as [`compile_native`] does: errors are rendered with a code frame.
/// One that names no native module is not parsed; one that does not parse
/// is left to the bundler to report.
#[cfg(feature = "bundle")]
pub(crate) fn check_module(
    source_type: SourceType,
    source: &str,
    modules: &NativeModules,
) -> Result<(), String> {
    if !modules.named_in(source) {
        return Ok(());
    }
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, source_type).parse();
    if !parsed.diagnostics.is_empty() {
        return Ok(());
    }
    let scoping = SemanticBuilder::new()
        .build(&parsed.program)
        .semantic
        .into_scoping();
    match check_named_imports(&parsed.program, &scoping, modules) {
        Some(err) => Err(err.render_with_source_code(source.to_owned())),
        None => Ok(()),
    }
}

/// The first named import or re-export of a native module that it does not
/// export: `import { createNativeValue } from "nsh"` bundles fine and only
/// fails when the app runs, so it is reported with its place in the source.
/// Only imported names the code uses as values count (`scoping` is the
/// program's, TypeScript compiled or not): the declarations also name types,
/// which need no `type`. A re-export is always a use: TypeScript keeps one
/// not marked `type`, which fails when the app runs if it names a type.
fn check_named_imports(
    program: &oxc::ast::ast::Program<'_>,
    scoping: &oxc::semantic::Scoping,
    modules: &NativeModules,
) -> Option<oxc::diagnostics::OxcDiagnostic> {
    use oxc::{
        ast::ast::{ImportDeclarationSpecifier, Statement},
        diagnostics::OxcDiagnostic,
        span::GetSpan,
    };
    if modules.exports.is_empty() {
        return None;
    }
    let missing = |module: &str, exports: &[String], name: &str, span, reexport: bool| {
        let error =
            OxcDiagnostic::error(format!("`{module}` has no export `{name}`")).with_label(span);
        if let Some(near) = closest_name(name, exports) {
            error.with_help(format!("did you mean `{near}`?"))
        } else if reexport {
            error.with_help(format!("if `{name}` is a type, write `export type`"))
        } else {
            error
        }
    };
    for statement in &program.body {
        match statement {
            Statement::ImportDeclaration(import) => {
                let module = import.source.value.as_str();
                let (true, Some(exports), Some(specifiers)) = (
                    !import.import_kind.is_type(),
                    modules.exports.get(module),
                    &import.specifiers,
                ) else {
                    continue;
                };
                for specifier in specifiers {
                    let ImportDeclarationSpecifier::ImportSpecifier(s) = specifier else {
                        continue;
                    };
                    let name = s.imported.name();
                    let used =
                        s.local.symbol_id.get().is_none_or(|id| {
                            scoping.get_resolved_references(id).any(|r| !r.is_type())
                        });
                    if s.import_kind.is_type()
                        || !used
                        || exports.iter().any(|e| e == name.as_str())
                    {
                        continue;
                    }
                    return Some(missing(module, exports, &name, s.imported.span(), false));
                }
            }
            Statement::ExportFromDeclaration(export) => {
                let module = export.source.value.as_str();
                let (true, Some(exports)) =
                    (!export.export_kind.is_type(), modules.exports.get(module))
                else {
                    continue;
                };
                for s in &export.specifiers {
                    let name = s.local.name();
                    if s.export_kind.is_type() || exports.iter().any(|e| e == name.as_str()) {
                        continue;
                    }
                    return Some(missing(module, exports, &name, s.local.span(), true));
                }
            }
            _ => {}
        }
    }
    None
}

/// The name in `names` closest to `name` (a typo or a rename), if any is
/// close enough to suggest.
fn closest_name<'a>(name: &str, names: &'a [String]) -> Option<&'a str> {
    let name = name.to_lowercase();
    let limit = (name.chars().count() / 3).clamp(1, 3);
    names
        .iter()
        .map(|n| (edit_distance(&name, &n.to_lowercase()), n))
        .filter(|(d, _)| *d <= limit)
        .min_by_key(|(d, _)| *d)
        .map(|(_, n)| n.as_str())
}

/// Edit distance where swapping two neighbouring characters counts as one
/// edit, like an insertion, deletion or substitution (the optimal string
/// alignment distance): swapped letters are among the most common typos.
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    // The rows for `a[..i - 1]`, `a[..i]` and `a[..=i]`.
    let mut before: Vec<usize> = vec![0; b.len() + 1];
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut row: Vec<usize> = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let mut d = (previous[j] + usize::from(ca != cb))
                .min(previous[j + 1] + 1)
                .min(row[j] + 1);
            if i > 0 && j > 0 && *ca == b[j - 1] && a[i - 1] == *cb {
                d = d.min(before[j - 1] + 1);
            }
            row[j + 1] = d;
        }
        std::mem::swap(&mut before, &mut previous);
        std::mem::swap(&mut previous, &mut row);
    }
    previous[b.len()]
}

/// TypeScript's import elision, once the JSX is compiled (a primitive's
/// tag made in place no longer references its import): import specifiers
/// nothing references go (an import of types only, without `type`, or of a
/// primitive only its tags use), and declarations left without any.
/// `scoping` is the program's.
fn elide_unused_imports(
    program: &mut oxc::ast::ast::Program<'_>,
    scoping: &oxc::semantic::Scoping,
) {
    use oxc::ast::ast::{ImportDeclarationSpecifier as S, Statement};
    let used = |local: &oxc::ast::ast::BindingIdentifier<'_>| {
        local
            .symbol_id
            .get()
            .is_none_or(|id| !scoping.get_resolved_reference_ids(id).is_empty())
    };
    program.body.retain_mut(|statement| {
        let Statement::ImportDeclaration(import) = statement else {
            return true;
        };
        let Some(specifiers) = &mut import.specifiers else {
            // `import "x"`: for its effects.
            return true;
        };
        if specifiers.is_empty() {
            return true;
        }
        specifiers.retain(|s| match s {
            S::ImportSpecifier(s) => used(&s.local),
            S::ImportDefaultSpecifier(s) => used(&s.local),
            S::ImportNamespaceSpecifier(s) => used(&s.local),
        });
        !specifiers.is_empty()
    });
}

/// Removes ANSI escape sequences (`ESC [ ... letter`).
pub(crate) fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn closest_names_are_only_suggested_when_near() {
        let names = ["AnimatedValue".to_owned(), "interpolate".to_owned()];
        assert_eq!(
            super::closest_name("animatedvalu", &names),
            Some("AnimatedValue")
        );
        assert_eq!(super::closest_name("createNative", &names), None);
        // Two swapped neighbouring letters are one edit.
        let names = ["Text".to_owned(), "View".to_owned(), "Button".to_owned()];
        assert_eq!(super::closest_name("Txet", &names), Some("Text"));
        assert_eq!(super::closest_name("Veiw", &names), Some("View"));
        assert_eq!(super::closest_name("Btuotn", &names), Some("Button"));
        // Still too far: two swaps in a short name, unrelated names.
        assert_eq!(super::closest_name("Ttex", &names), None);
        assert_eq!(super::closest_name("xeTt", &names), None);
        assert_eq!(super::closest_name("Image", &names), None);
        let names = ["AnimatedValue".to_owned(), "interpolate".to_owned()];
        assert_eq!(
            super::closest_name("AnimtaedValue", &names),
            Some("AnimatedValue")
        );
    }

    #[test]
    fn edit_distance_counts_a_swap_as_one_edit() {
        use super::edit_distance;
        assert_eq!(edit_distance("", ""), 0);
        assert_eq!(edit_distance("", "abc"), 3);
        assert_eq!(edit_distance("abc", ""), 3);
        assert_eq!(edit_distance("text", "text"), 0);
        assert_eq!(edit_distance("txet", "text"), 1);
        assert_eq!(edit_distance("ab", "ba"), 1);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        // Optimal string alignment edits no substring twice.
        assert_eq!(edit_distance("ca", "abc"), 3);
    }

    #[test]
    fn position_clamps_non_char_boundary_offset() {
        let source = "a\n日b";
        // `'日'` occupies bytes 2..5 on line 2, column 1.
        assert_eq!(super::position(source, 2), (2, 1));
        assert_eq!(super::position(source, 3), (2, 1));
        assert_eq!(super::position(source, 4), (2, 1));
        assert_eq!(super::position(source, 5), (2, 2));
        assert_eq!(super::position(source, 99), (2, 3));
    }
}
