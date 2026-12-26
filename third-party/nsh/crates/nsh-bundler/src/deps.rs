//! Static dependency graph for `nsh test --changed`: traces every file a
//! test file can reach through static imports, re-exports, static `import()`,
//! and `open(...)` calls from `"nsh/test"`.
//!
//! Uses `oxc` for parsing and `oxc_resolver` with the app's `nsh.json`
//! `"resolve"` setup (aliases, conditions, and `nsh.lock` nshm exports) so
//! resolution matches the bundler without running a full Rolldown build per
//! test file. Anything that cannot be statically proven complete (syntax
//! errors, dynamic `import(expr)`, dynamic `open(expr)`, or unresolved
//! specifiers) sets [`TestDeps::opaque`] so callers fall back conservatively.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
};

use oxc::{
    allocator::Allocator,
    ast::ast::{
        BindingPattern, CallExpression, Expression, IdentifierReference,
        ImportDeclarationSpecifier, ImportExpression, Statement, VariableDeclarationKind,
    },
    ast_visit::{Visit, walk},
    parser::Parser,
    semantic::{Scoping, SemanticBuilder, SymbolId},
    span::SourceType,
};
use oxc_resolver::{AliasValue, ResolveError, ResolveOptions, Resolver};

use crate::{BundleError, ResolveSetup};

/// What files a single test file depends on.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct TestDeps {
    /// Canonical paths of every file this test file can reach: itself,
    /// transitive module/asset imports, and apps opened via `open(...)`.
    pub files: BTreeSet<PathBuf>,
    /// Set when the dependency set cannot be proven complete (dynamic
    /// `import()`, dynamic `open()`, parse failure, or unresolved path).
    pub opaque: Option<String>,
}

/// Traces the dependency closure of each test file in `test_files` for the
/// app rooted at `app_dir`.
///
/// `native_specifiers` lists any additional native module specifiers served
/// by the app's own Rust UI sets so they are not flagged as unresolved
/// imports.
pub fn trace_test_files(
    app_dir: &Path,
    test_files: &[PathBuf],
    native_specifiers: &[String],
) -> Result<BTreeMap<PathBuf, TestDeps>, BundleError> {
    let app_dir = dunce::canonicalize(app_dir).unwrap_or_else(|_| app_dir.to_path_buf());
    let setup = ResolveSetup::read(&app_dir)?.with_nshm(&app_dir)?;
    let resolver = build_resolver(&setup);

    let aliased: HashSet<String> = setup.alias.iter().map(|(from, _)| from.clone()).collect();
    let mut natives: HashSet<String> = native_specifiers.iter().cloned().collect();
    for spec in nsh_core::js::NATIVE_MODULES {
        natives.insert((*spec).to_owned());
    }
    for spec in nsh_core::js::STANDARD_MODULES {
        natives.insert((*spec).to_owned());
    }
    for registry in nsh_core::runtime::registries() {
        if let Some(spec) = registry.specifier() {
            natives.insert(spec.to_owned());
        }
    }
    for (_, specifier) in &setup.nshm_modules {
        natives.insert(specifier.clone());
    }

    let mut scan_cache: HashMap<PathBuf, FileScan> = HashMap::new();
    let mut out = BTreeMap::new();

    for test_file in test_files {
        let canonical = dunce::canonicalize(test_file).unwrap_or_else(|_| test_file.clone());
        let test_dir = canonical
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();

        let mut deps = TestDeps::default();
        let mut queue = VecDeque::new();
        let mut visited = HashSet::new();
        queue.push_back(canonical.clone());
        visited.insert(canonical.clone());

        while let Some(file) = queue.pop_front() {
            deps.files.insert(file.clone());
            // Do not crawl inside `node_modules`: package/lockfile changes
            // trigger a full fallback, and skipping internal package graphs
            // keeps tracing fast.
            if in_node_modules(&file) {
                continue;
            }
            if !is_js_or_ts(&file) {
                add_density_variants(&file, &mut deps.files);
                continue;
            }

            let scan = scan_cache
                .entry(file.clone())
                .or_insert_with(|| scan_file(&file))
                .clone();

            if let Some(reason) = scan.opaque {
                deps.opaque.get_or_insert(reason);
            }

            let file_dir = file.parent().unwrap_or_else(|| Path::new("."));
            for raw_spec in &scan.imports {
                let spec = strip_query_and_hash(raw_spec);
                if spec.is_empty() {
                    continue;
                }
                if !aliased.contains(spec) && is_native_specifier(spec, &natives) {
                    continue;
                }
                match resolver.resolve(file_dir, spec) {
                    Ok(resolution) => {
                        let resolved = dunce::canonicalize(resolution.path())
                            .unwrap_or_else(|_| resolution.path().to_path_buf());
                        if visited.insert(resolved.clone()) {
                            queue.push_back(resolved);
                        }
                    }
                    Err(ResolveError::Ignored(_)) => {}
                    Err(_) => {
                        deps.opaque.get_or_insert_with(|| {
                            format!("unresolved import {raw_spec:?} in {}", display_name(&file))
                        });
                    }
                }
            }

            for entry in &scan.open_entries {
                match resolve_open_entry(&test_dir, entry) {
                    Some(opened) => {
                        if visited.insert(opened.clone()) {
                            queue.push_back(opened);
                        }
                    }
                    None => {
                        deps.opaque.get_or_insert_with(|| {
                            format!("unresolved open({entry:?}) in {}", display_name(&file))
                        });
                    }
                }
            }
        }

        out.insert(test_file.clone(), deps);
    }

    Ok(out)
}

/// Returns the app-wide implicit files (theme file and locale files) that
/// affect every test run of `app_dir` without being imported in JS/TS.
pub fn app_implicit_files(app_dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Ok(Some(text)) = crate::app_dir::read_optional(&app_dir.join(crate::app_dir::CONFIG))
        && let Ok(config) = serde_json::from_str::<serde_json::Value>(&text)
        && let Some(theme) = config.get("theme").and_then(|v| v.as_str())
        && let Ok(path) = dunce::canonicalize(app_dir.join(theme))
    {
        files.push(path);
    }
    for locale in nsh_i18n::locale_files(app_dir) {
        if let Ok(path) = dunce::canonicalize(&locale) {
            files.push(path);
        }
    }
    files
}

fn build_resolver(setup: &ResolveSetup) -> Resolver {
    let browser = setup
        .conditions
        .as_ref()
        .is_none_or(|c| c.iter().any(|c| c == "browser"));
    let condition_names = match &setup.conditions {
        Some(custom) => {
            let mut names = custom.clone();
            for extra in ["import", "module", "default"] {
                if !names.iter().any(|n| n == extra) {
                    names.push(extra.to_owned());
                }
            }
            names
        }
        None => vec![
            "browser".into(),
            "import".into(),
            "module".into(),
            "default".into(),
        ],
    };
    let main_fields = if browser {
        vec!["browser".into(), "module".into(), "main".into()]
    } else {
        vec!["module".into(), "main".into()]
    };
    let alias = setup
        .alias
        .iter()
        .map(|(from, targets)| {
            let values = targets
                .iter()
                .map(|target| match target {
                    Some(path) => AliasValue::Path(path.clone()),
                    None => AliasValue::Ignore,
                })
                .collect();
            (from.clone(), values)
        })
        .collect();

    Resolver::new(ResolveOptions {
        extensions: vec![
            ".tsx".into(),
            ".ts".into(),
            ".jsx".into(),
            ".js".into(),
            ".mjs".into(),
            ".cjs".into(),
            ".mts".into(),
            ".cts".into(),
            ".json".into(),
        ],
        extension_alias: vec![
            (
                ".js".into(),
                vec![".ts".into(), ".tsx".into(), ".js".into(), ".jsx".into()],
            ),
            (".jsx".into(), vec![".tsx".into(), ".jsx".into()]),
            (".mjs".into(), vec![".mts".into(), ".mjs".into()]),
            (".cjs".into(), vec![".cts".into(), ".cjs".into()]),
        ],
        condition_names,
        main_fields,
        alias,
        tsconfig: None,
        ..ResolveOptions::default()
    })
}

fn is_native_specifier(spec: &str, natives: &HashSet<String>) -> bool {
    spec == "nsh" || spec.starts_with("nsh/") || spec.starts_with("nsh:") || natives.contains(spec)
}

fn strip_query_and_hash(spec: &str) -> &str {
    let spec = spec.split('#').next().unwrap_or(spec);
    spec.split('?').next().unwrap_or(spec)
}

fn in_node_modules(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, std::path::Component::Normal(name) if name == "node_modules"))
}

fn is_js_or_ts(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts")
    )
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Resolves an `open(entry)` path the same way `nsh-testing`'s `Session::open`
/// does: relative to the test file's directory, with directories resolving to
/// their `nsh.json` `"entry"` or `App.tsx`.
fn resolve_open_entry(test_dir: &Path, entry: &str) -> Option<PathBuf> {
    let joined = test_dir.join(entry);
    let canonical = dunce::canonicalize(&joined).ok()?;
    if canonical.is_file() {
        return Some(canonical);
    }
    if canonical.is_dir() {
        if let Ok(Some(configured)) = crate::app_dir::config_entry(&canonical) {
            return dunce::canonicalize(configured).ok();
        }
        return dunce::canonicalize(canonical.join(crate::app_dir::ENTRY)).ok();
    }
    None
}

/// Bitmap image assets in NSH automatically load pixel-density sibling files
/// (`@1.5x`..`@4x`, matching [`crate::plugin::variants`]) when present;
/// include them in the dependency set so editing a density variant re-runs
/// tests that import the base image.
fn add_density_variants(path: &Path, files: &mut BTreeSet<PathBuf>) {
    for (_, variant) in crate::plugin::variants(path) {
        if let Ok(canonical) = dunce::canonicalize(&variant) {
            files.insert(canonical);
        }
    }
}

#[derive(Debug, Clone, Default)]
struct FileScan {
    imports: Vec<String>,
    open_entries: Vec<String>,
    opaque: Option<String>,
}

fn scan_file(path: &Path) -> FileScan {
    let source = match std::fs::read_to_string(path) {
        Ok(source) => source,
        Err(err) => {
            return FileScan {
                opaque: Some(format!("could not read {}: {err}", display_name(path))),
                ..FileScan::default()
            };
        }
    };
    let source_type = match SourceType::from_path(path) {
        Ok(st) => st,
        Err(_) => SourceType::tsx(),
    };
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, &source, source_type).parse();
    if !parsed.diagnostics.is_empty() {
        return FileScan {
            opaque: Some(format!("could not parse {}", display_name(path))),
            ..FileScan::default()
        };
    }

    let scoping = SemanticBuilder::new()
        .build(&parsed.program)
        .semantic
        .into_scoping();

    // Static imports/re-exports and top-level `const` string literals only
    // live in `program.body`; resolve them by lexical `SymbolId` so local
    // bindings shadowing a top-level `const` or `open` import are distinguished.
    let mut visitor = DepVisitor {
        file_name: display_name(path),
        scoping,
        consts: HashMap::new(),
        open_idents: HashSet::new(),
        open_namespaces: HashSet::new(),
        scan: FileScan::default(),
    };
    for stmt in &parsed.program.body {
        match stmt {
            Statement::ImportDeclaration(it) => {
                let source = it.source.value.as_str();
                visitor.scan.imports.push(source.to_owned());
                if source == "nsh/test" {
                    for spec in it.specifiers.iter().flatten() {
                        match spec {
                            ImportDeclarationSpecifier::ImportSpecifier(named)
                                if named.imported.name().as_str() == "open" =>
                            {
                                if let Some(sym) = named.local.symbol_id.get() {
                                    visitor.open_idents.insert(sym);
                                }
                            }
                            ImportDeclarationSpecifier::ImportNamespaceSpecifier(ns) => {
                                if let Some(sym) = ns.local.symbol_id.get() {
                                    visitor.open_namespaces.insert(sym);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            Statement::ExportFromDeclaration(it) => {
                visitor
                    .scan
                    .imports
                    .push(it.source.value.as_str().to_owned());
            }
            Statement::ExportAllDeclaration(it) => {
                visitor
                    .scan
                    .imports
                    .push(it.source.value.as_str().to_owned());
            }
            Statement::VariableDeclaration(it) => {
                let is_const = it.kind == VariableDeclarationKind::Const;
                for decl in &it.declarations {
                    if let BindingPattern::BindingIdentifier(id) = &decl.id
                        && let Some(sym) = id.symbol_id.get()
                    {
                        let value = is_const
                            .then(|| decl.init.as_ref().and_then(static_string_expr))
                            .flatten();
                        visitor
                            .consts
                            .entry(sym)
                            .and_modify(|existing| *existing = None)
                            .or_insert(value);
                    }
                }
            }
            _ => {}
        }
    }

    visitor.visit_program(&parsed.program);
    visitor.scan
}

struct DepVisitor {
    file_name: String,
    scoping: Scoping,
    /// `Some(value)` if bound once at module scope as a `const` string
    /// literal, `None` if ambiguous or non-string.
    consts: HashMap<SymbolId, Option<String>>,
    open_idents: HashSet<SymbolId>,
    open_namespaces: HashSet<SymbolId>,
    scan: FileScan,
}

impl<'a> Visit<'a> for DepVisitor {
    fn visit_import_expression(&mut self, it: &ImportExpression<'a>) {
        if let Some(spec) = self.eval_string(&it.source) {
            self.scan.imports.push(spec);
        } else {
            self.scan
                .opaque
                .get_or_insert_with(|| format!("dynamic import() in {}", self.file_name));
        }
        walk::walk_import_expression(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if (!self.open_idents.is_empty() || !self.open_namespaces.is_empty())
            && self.is_open_callee(&it.callee)
        {
            let entry = it
                .arguments
                .first()
                .and_then(|arg| arg.as_expression())
                .and_then(|expr| self.eval_string(expr));
            if let Some(entry) = entry {
                self.scan.open_entries.push(entry);
            } else {
                self.scan
                    .opaque
                    .get_or_insert_with(|| format!("dynamic open() call in {}", self.file_name));
            }
        }
        walk::walk_call_expression(self, it);
    }
}

impl DepVisitor {
    fn resolve_symbol(&self, id: &IdentifierReference<'_>) -> Option<SymbolId> {
        id.reference_id
            .get()
            .and_then(|ref_id| self.scoping.get_reference(ref_id).symbol_id())
    }

    fn is_open_callee(&self, callee: &Expression<'_>) -> bool {
        match callee.get_inner_expression() {
            Expression::Identifier(id) => self
                .resolve_symbol(id)
                .is_some_and(|sym| self.open_idents.contains(&sym)),
            Expression::StaticMemberExpression(member) => {
                member.property.name.as_str() == "open"
                    && matches!(
                        member.object.get_inner_expression(),
                        Expression::Identifier(id)
                            if self
                                .resolve_symbol(id)
                                .is_some_and(|sym| self.open_namespaces.contains(&sym))
                    )
            }
            Expression::ComputedMemberExpression(member) => {
                static_string_expr(&member.expression).as_deref() == Some("open")
                    && matches!(
                        member.object.get_inner_expression(),
                        Expression::Identifier(id)
                            if self
                                .resolve_symbol(id)
                                .is_some_and(|sym| self.open_namespaces.contains(&sym))
                    )
            }
            _ => false,
        }
    }

    fn eval_string(&self, expr: &Expression<'_>) -> Option<String> {
        let expr = expr.get_inner_expression();
        static_string_expr(expr).or_else(|| match expr {
            Expression::Identifier(id) => self
                .resolve_symbol(id)
                .and_then(|sym| self.consts.get(&sym).cloned().flatten()),
            _ => None,
        })
    }
}

fn static_string_expr(expr: &Expression<'_>) -> Option<String> {
    match expr.get_inner_expression() {
        Expression::StringLiteral(lit) => Some(lit.value.as_str().to_owned()),
        Expression::TemplateLiteral(tpl) if tpl.expressions.is_empty() => tpl
            .quasis
            .iter()
            .map(|q| q.value.cooked.as_deref())
            .collect(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("nsh-deps-{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dunce::canonicalize(&dir).unwrap()
    }

    fn write(root: &Path, rel: &str, content: &str) -> PathBuf {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        dunce::canonicalize(&path).unwrap()
    }

    #[test]
    fn traces_static_imports_reexports_and_open_entries() {
        let dir = temp_dir("static-and-open");
        write(&dir, "nsh.json", "{}");
        let leaf = write(&dir, "src/leaf.ts", "export const x = 1;\n");
        let barrel = write(&dir, "src/index.ts", "export { x } from './leaf';\n");
        let app = write(
            &dir,
            "App.tsx",
            "import { x } from './src';\nimport { mount, Text } from 'nsh';\nmount(() => <Text>{x}</Text>);\n",
        );
        let fixture = write(
            &dir,
            "tests/fixtures/only.tsx",
            "import { mount, Text } from 'nsh';\nmount(() => <Text>hi</Text>);\n",
        );
        let test_app = write(
            &dir,
            "tests/app.test.tsx",
            "import { open, test } from 'nsh/test';\ntest('a', async () => { await open('../App.tsx'); });\n",
        );
        let test_fix = write(
            &dir,
            "tests/fix.test.tsx",
            "import { open as launch, test } from 'nsh/test';\nconst FIX = './fixtures/only.tsx' as const;\ntest('f', async () => { await launch(FIX); });\n",
        );

        let graph = trace_test_files(&dir, &[test_app.clone(), test_fix.clone()], &[]).unwrap();
        let app_deps = &graph[&test_app];
        assert!(app_deps.opaque.is_none(), "{:?}", app_deps.opaque);
        assert!(app_deps.files.contains(&test_app));
        assert!(app_deps.files.contains(&app));
        assert!(app_deps.files.contains(&barrel));
        assert!(app_deps.files.contains(&leaf));
        assert!(!app_deps.files.contains(&fixture));

        let fix_deps = &graph[&test_fix];
        assert!(fix_deps.opaque.is_none(), "{:?}", fix_deps.opaque);
        assert!(fix_deps.files.contains(&test_fix));
        assert!(fix_deps.files.contains(&fixture));
        assert!(!fix_deps.files.contains(&leaf));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn marks_dynamic_open_and_dynamic_import_opaque() {
        let dir = temp_dir("dynamic");
        write(&dir, "nsh.json", "{}");
        let t_open = write(
            &dir,
            "tests/dyn-open.test.tsx",
            "import { open, test } from 'nsh/test';\nasync function run(p: string) { await open(p); }\ntest('d', () => run('./a.tsx'));\n",
        );
        let t_imp = write(
            &dir,
            "tests/dyn-imp.test.tsx",
            "import { test } from 'nsh/test';\ntest('d', async () => { let p = './x'; await import(p); });\n",
        );

        let graph = trace_test_files(&dir, &[t_open.clone(), t_imp.clone()], &[]).unwrap();
        assert!(
            graph[&t_open]
                .opaque
                .as_deref()
                .is_some_and(|r| r.contains("dynamic open()")),
            "{:?}",
            graph[&t_open].opaque
        );
        assert!(
            graph[&t_imp]
                .opaque
                .as_deref()
                .is_some_and(|r| r.contains("dynamic import()")),
            "{:?}",
            graph[&t_imp].opaque
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn respects_nsh_json_resolve_aliases_and_density_variants() {
        let dir = temp_dir("aliases");
        write(
            &dir,
            "nsh.json",
            r#"{ "resolve": { "alias": { "@shared": "./shared/util.ts" } } }"#,
        );
        let util = write(&dir, "shared/util.ts", "export const v = 42;\n");
        let img = write(&dir, "assets/icon.png", "png");
        let img2x = write(&dir, "assets/icon@2x.png", "png2x");
        let test_file = write(
            &dir,
            "App.test.tsx",
            "import { v } from '@shared';\nimport icon from './assets/icon.png?url';\nconsole.log(v, icon);\n",
        );

        let graph = trace_test_files(&dir, std::slice::from_ref(&test_file), &[]).unwrap();
        let deps = &graph[&test_file];
        assert!(deps.opaque.is_none(), "{:?}", deps.opaque);
        assert!(deps.files.contains(&util));
        assert!(deps.files.contains(&img));
        assert!(deps.files.contains(&img2x));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn traces_all_image_scales_and_heic_variants_case_insensitively() {
        let dir = temp_dir("density-scales-and-heic");
        write(&dir, "nsh.json", "{}");
        let png = write(&dir, "assets/logo.png", "1x");
        let png15 = write(&dir, "assets/logo@1.5x.png", "1.5x");
        let png2 = write(&dir, "assets/logo@2x.png", "2x");
        let png3 = write(&dir, "assets/logo@3x.png", "3x");
        let png4 = write(&dir, "assets/logo@4x.png", "4x");
        let upper_png = write(&dir, "assets/badge.PNG", "1x");
        let upper_png15 = write(&dir, "assets/badge@1.5x.PNG", "1.5x");
        let upper_png4 = write(&dir, "assets/badge@4x.PNG", "4x");
        let heic = write(&dir, "assets/photo.heic", "1x");
        let heic15 = write(&dir, "assets/photo@1.5x.heic", "1.5x");
        let heic2 = write(&dir, "assets/photo@2x.heic", "2x");
        let heic4 = write(&dir, "assets/photo@4x.heic", "4x");
        let upper_heic = write(&dir, "assets/banner.HEIC", "1x");
        let upper_heic2 = write(&dir, "assets/banner@2x.HEIC", "2x");
        let svg = write(&dir, "assets/mark.svg", "<svg/>");
        let svg2 = write(&dir, "assets/mark@2x.svg", "<svg/>");
        let test_file = write(
            &dir,
            "App.test.tsx",
            concat!(
                "import logo from './assets/logo.png';\n",
                "import badge from './assets/badge.PNG';\n",
                "import photo from './assets/photo.heic';\n",
                "import banner from './assets/banner.HEIC';\n",
                "import mark from './assets/mark.svg';\n",
                "console.log(logo, badge, photo, banner, mark);\n",
            ),
        );

        let graph = trace_test_files(&dir, std::slice::from_ref(&test_file), &[]).unwrap();
        let deps = &graph[&test_file];
        assert!(deps.opaque.is_none(), "{:?}", deps.opaque);
        for expected in [
            &png,
            &png15,
            &png2,
            &png3,
            &png4,
            &upper_png,
            &upper_png15,
            &upper_png4,
            &heic,
            &heic15,
            &heic2,
            &heic4,
            &upper_heic,
            &upper_heic2,
            &svg,
        ] {
            assert!(
                deps.files.contains(expected),
                "missing expected dependency {}",
                expected.display()
            );
        }
        assert!(
            !deps.files.contains(&svg2),
            "SVG imports must not track density variants"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skips_density_variants_for_already_suffixed_imports() {
        let dir = temp_dir("density-already-suffixed");
        write(&dir, "nsh.json", "{}");
        let logo2x = write(&dir, "assets/logo@2x.png", "2x");
        let logo2x_2x = write(&dir, "assets/logo@2x@2x.png", "double");
        let logo15x = write(&dir, "assets/logo@1.5x.png", "1.5x");
        let logo15x_2x = write(&dir, "assets/logo@1.5x@2x.png", "double");
        let invalid = write(&dir, "assets/flag@infx.png", "1x");
        let invalid_15x = write(&dir, "assets/flag@infx@1.5x.png", "1.5x");
        let invalid_2x = write(&dir, "assets/flag@infx@2x.png", "2x");
        let test_file = write(
            &dir,
            "App.test.tsx",
            concat!(
                "import a from './assets/logo@2x.png';\n",
                "import b from './assets/logo@1.5x.png';\n",
                "import c from './assets/flag@infx.png';\n",
                "console.log(a, b, c);\n",
            ),
        );

        let graph = trace_test_files(&dir, std::slice::from_ref(&test_file), &[]).unwrap();
        let deps = &graph[&test_file];
        assert!(deps.opaque.is_none(), "{:?}", deps.opaque);
        assert!(deps.files.contains(&logo2x));
        assert!(deps.files.contains(&logo15x));
        assert!(deps.files.contains(&invalid));
        assert!(deps.files.contains(&invalid_15x));
        assert!(deps.files.contains(&invalid_2x));
        assert!(
            !deps.files.contains(&logo2x_2x),
            "already-suffixed @2x import must not generate nested variants"
        );
        assert!(
            !deps.files.contains(&logo15x_2x),
            "already-suffixed @1.5x import must not generate nested variants"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn respects_lexical_shadowing_for_consts_and_open_imports() {
        let dir = temp_dir("lexical-shadowing");
        write(&dir, "nsh.json", "{}");
        let app = write(
            &dir,
            "App.tsx",
            "export default function App() { return null; }\n",
        );

        // 1. A parameter shadowing a top-level `const` passed to `open()` is
        // dynamic and must mark the test opaque instead of resolving to App.tsx.
        let shadowed_open_arg = write(
            &dir,
            "shadowed-open-arg.test.tsx",
            concat!(
                "import { open } from 'nsh/test';\n",
                "const entry = './App.tsx';\n",
                "function run(entry: string) { return open(entry); }\n",
                "void entry; void run;\n",
            ),
        );

        // 2. A block-scoped binding shadowing a top-level `const` passed to
        // `import()` is also dynamic and must mark the test opaque.
        let shadowed_import_arg = write(
            &dir,
            "shadowed-import-arg.test.tsx",
            concat!(
                "const target = './App.tsx';\n",
                "async function load(flag: boolean) {\n",
                "  let target = flag ? './App.tsx' : './Other.tsx';\n",
                "  return import(target);\n",
                "}\n",
                "void target; void load;\n",
            ),
        );

        // 3. A local parameter shadowing imported `open` (or namespace `T`) is
        // not `nsh/test`'s `open()` and must not falsely mark the test opaque.
        let shadowed_open_callee = write(
            &dir,
            "shadowed-open-callee.test.tsx",
            concat!(
                "import { open } from 'nsh/test';\n",
                "import * as T from 'nsh/test';\n",
                "const entry = './App.tsx';\n",
                "function fake(open: (s: string) => void, T: { open(s: string): void }, p: string) {\n",
                "  open(p);\n",
                "  T.open(p);\n",
                "}\n",
                "open(entry);\n",
                "void fake;\n",
            ),
        );

        let graph = trace_test_files(
            &dir,
            &[
                shadowed_open_arg.clone(),
                shadowed_import_arg.clone(),
                shadowed_open_callee.clone(),
            ],
            &[],
        )
        .unwrap();

        assert!(
            graph[&shadowed_open_arg].opaque.is_some(),
            "shadowed parameter in open(entry) must be opaque: {:?}",
            graph[&shadowed_open_arg]
        );
        assert!(
            graph[&shadowed_import_arg].opaque.is_some(),
            "shadowed block binding in import(target) must be opaque: {:?}",
            graph[&shadowed_import_arg]
        );

        let clean = &graph[&shadowed_open_callee];
        assert!(
            clean.opaque.is_none(),
            "shadowed local open/T.open must not mark test opaque: {:?}",
            clean.opaque
        );
        assert!(clean.files.contains(&app));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
