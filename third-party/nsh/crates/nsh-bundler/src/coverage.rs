//! Coverage counters for the original module, before JSX lowering.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Mutex,
};

use nsh_js::{COVERAGE_GLOBAL, CoveragePoint};
use oxc::{
    allocator::{Allocator, ArenaVec, TakeIn},
    ast::{
        ast::{
            ArrowFunctionBody, ArrowFunctionExpression, Declaration, DoWhileStatement,
            ExportDefaultDeclarationKind, Expression, ForInStatement, ForOfStatement, ForStatement,
            Function, IfStatement, Program, SimpleAssignmentTarget, Statement, WhileStatement,
            WithStatement,
        },
        builder::AstBuilder,
    },
    ast_visit::{Visit, VisitMut, walk, walk_mut},
    parser::Parser,
    semantic::Scoping,
    span::{GetSpan, SPAN, SourceType, Span},
    syntax::{number::NumberBase, operator::UpdateOperator, scope::ScopeFlags},
};

pub(crate) const PREFIX: &str = "nsh-coverage:";

#[derive(Debug)]
pub(crate) struct Modules {
    pub(crate) root: PathBuf,
    pub(crate) sources: Mutex<HashMap<String, String>>,
}

impl Modules {
    pub(crate) fn path(&self, file: &Path) -> Option<String> {
        let path = file.strip_prefix(&self.root).ok()?;
        if path
            .components()
            .any(|c| matches!(c.as_os_str().to_str(), Some("node_modules" | ".nsh")))
            || !matches!(path.extension()?.to_str()?, "tsx" | "ts" | "jsx" | "js")
            || path.file_stem()?.to_str()?.ends_with(".test")
        {
            return None;
        }
        let path = path
            .iter()
            .map(|part| part.to_str())
            .collect::<Option<Vec<_>>>()?
            .join("/");
        (!path.contains(['\n', '\r'])).then_some(path)
    }

    pub(crate) fn add(&self, specifier: String, path: &str, points: &[CoveragePoint]) {
        if points.is_empty() {
            return;
        }
        let path = serde_json::Value::String(path.to_owned());
        let positions =
            serde_json::Value::String(serde_json::to_string(points).expect("coverage map"));
        let length = points.len();
        let code = format!(
            "export const hits = new Array({length}).fill(0);\n\
             (globalThis.{COVERAGE_GLOBAL} ??= []).push([{path}, {positions}, hits]);"
        );
        self.sources.lock().unwrap().insert(specifier, code);
    }
}

// TypeScript lowering can give generated nodes real source spans.
#[derive(Default)]
pub(crate) struct OriginalSpans {
    statements: HashSet<Span>,
    functions: HashSet<Span>,
    arrows: HashMap<Span, Option<Span>>,
}

impl OriginalSpans {
    pub(crate) fn of(program: &Program<'_>) -> Self {
        let mut spans = Self::default();
        spans.visit_program(program);
        spans
    }
}

impl<'a> Visit<'a> for OriginalSpans {
    fn visit_statement(&mut self, stmt: &Statement<'a>) {
        if let Some(span) = statement_span(stmt) {
            self.statements.insert(span);
            if let Statement::ExportDeclaration(export) = stmt {
                // Namespace exports lose their export wrapper in JS.
                self.statements.insert(export.declaration.span());
            }
        }
        walk::walk_statement(self, stmt);
    }

    fn visit_function(&mut self, function: &Function<'a>, flags: ScopeFlags) {
        if function.body.is_some() {
            self.functions.insert(function.span);
        }
        walk::walk_function(self, function, flags);
    }

    fn visit_arrow_function_expression(&mut self, arrow: &ArrowFunctionExpression<'a>) {
        let expression =
            (!matches!(arrow.body, ArrowFunctionBody::FunctionBody(_))).then(|| arrow.body.span());
        self.arrows.insert(arrow.span, expression);
        walk::walk_arrow_function_expression(self, arrow);
    }
}

fn statement_span(stmt: &Statement<'_>) -> Option<Span> {
    let executable = match stmt {
        Statement::BlockStatement(_)
        | Statement::EmptyStatement(_)
        | Statement::FunctionDeclaration(_)
        | Statement::ImportDeclaration(_)
        | Statement::ExportAllDeclaration(_)
        | Statement::ExportNamedDeclaration(_)
        | Statement::TSEnumDeclaration(_)
        | Statement::TSNamespaceDeclaration(_)
        | Statement::TSExternalModuleDeclaration(_)
        | Statement::TSGlobalDeclaration(_)
        | Statement::TSTypeAliasDeclaration(_)
        | Statement::TSInterfaceDeclaration(_) => false,
        Statement::ExportDeclaration(export) => matches!(
            export.declaration,
            Declaration::VariableDeclaration(_)
                | Declaration::ClassDeclaration(_)
                | Declaration::TSImportEqualsDeclaration(_)
        ),
        Statement::ExportDefaultDeclaration(export) => !matches!(
            export.declaration,
            ExportDefaultDeclarationKind::FunctionDeclaration(_)
        ),
        _ => true,
    };
    let span = stmt.span();
    (executable && !span.is_empty()).then_some(span)
}

pub(crate) fn instrument<'a>(
    allocator: &'a Allocator,
    program: &mut Program<'a>,
    source: &str,
    specifier: &str,
    scoping: &Scoping,
    original: &OriginalSpans,
) -> Vec<CoveragePoint> {
    let binding = (0..)
        .map(|n| format!("__nsh_coverage_{n}"))
        .find(|name| {
            !scoping.symbol_names().any(|symbol| symbol == name.as_str())
                && !scoping
                    .root_unresolved_references()
                    .contains_key(name.as_str())
        })
        .expect("a fresh coverage binding");
    let mut visitor = Instrument {
        builder: AstBuilder::new(allocator),
        binding: allocator.alloc_str(&binding),
        source,
        original,
        newlines: source
            .match_indices('\n')
            .map(|(offset, _)| offset)
            .collect(),
        points: Vec::new(),
        names: HashSet::new(),
    };
    visitor.visit_statements(&mut program.body);
    if !visitor.points.is_empty() {
        // The counters are a dependency of this module so that an exported
        // function can use them before its module body runs in an import cycle.
        let specifier = serde_json::Value::String(specifier.to_owned());
        let import =
            allocator.alloc_str(&format!("import {{ hits as {binding} }} from {specifier};"));
        let mut parsed = Parser::new(allocator, import, SourceType::mjs())
            .parse()
            .program;
        let stmt = &mut parsed.body[0];
        ClearSpans.visit_statement(stmt);
        program.body.insert(0, stmt.take_in(&visitor.builder));
    }
    visitor.points
}

struct ClearSpans;

impl VisitMut<'_> for ClearSpans {
    fn visit_span(&mut self, span: &mut Span) {
        *span = SPAN;
    }
}

struct Instrument<'a, 's> {
    builder: AstBuilder<'a>,
    binding: &'a str,
    source: &'s str,
    original: &'s OriginalSpans,
    newlines: Vec<usize>,
    points: Vec<CoveragePoint>,
    names: HashSet<String>,
}

impl<'a> Instrument<'a, '_> {
    fn line(&self, span: Span) -> u32 {
        self.newlines
            .partition_point(|&end| end < span.start as usize) as u32
            + 1
    }

    fn hit(&mut self, point: CoveragePoint) -> Statement<'a> {
        let index = self.points.len() as f64;
        self.points.push(point);
        let b = &self.builder;
        let target = SimpleAssignmentTarget::new_computed_member_expression(
            SPAN,
            Expression::new_identifier(SPAN, self.binding, b),
            Expression::new_numeric_literal(SPAN, index, None, NumberBase::Decimal, b),
            false,
            b,
        );
        Statement::new_expression_statement(
            SPAN,
            Expression::new_update_expression(SPAN, UpdateOperator::Increment, false, target, b),
            b,
        )
    }

    fn function_hit(&mut self, span: Span, name: Option<&str>) -> Statement<'a> {
        let line = self.line(span);
        let name = match name {
            Some(name) if self.names.insert(name.to_owned()) => name.to_owned(),
            name => {
                let start = if line > 1 {
                    self.newlines[line as usize - 2] + 1
                } else {
                    0
                };
                let column = self.source[start..span.start as usize].chars().count() + 1;
                format!("({}:{line}:{column})", name.unwrap_or("anonymous"))
            }
        };
        self.hit((line, Some(name)))
    }

    fn statement_hit(&mut self, stmt: &Statement<'_>) -> Option<Statement<'a>> {
        let span = statement_span(stmt)?;
        self.original
            .statements
            .contains(&span)
            .then(|| self.hit((self.line(span), None)))
    }

    fn single_body(&mut self, body: &mut Statement<'a>) {
        if let Some(hit) = self.statement_hit(body) {
            let span = body.span();
            let original = body.take_in(&self.builder);
            let statements = ArenaVec::from_iter_in([hit, original], &self.builder);
            *body = Statement::new_block_statement(span, statements, &self.builder);
        }
    }
}

impl<'a> VisitMut<'a> for Instrument<'a, '_> {
    fn visit_statements(&mut self, statements: &mut ArenaVec<'a, Statement<'a>>) {
        for mut stmt in statements.take_in(&self.builder) {
            self.visit_statement(&mut stmt);
            if let Some(hit) = self.statement_hit(&stmt) {
                statements.push(hit);
            }
            statements.push(stmt);
        }
    }

    fn visit_if_statement(&mut self, stmt: &mut IfStatement<'a>) {
        walk_mut::walk_if_statement(self, stmt);
        self.single_body(&mut stmt.consequent);
        if let Some(alternate) = &mut stmt.alternate {
            self.single_body(alternate);
        }
    }

    fn visit_while_statement(&mut self, stmt: &mut WhileStatement<'a>) {
        walk_mut::walk_while_statement(self, stmt);
        self.single_body(&mut stmt.body);
    }

    fn visit_do_while_statement(&mut self, stmt: &mut DoWhileStatement<'a>) {
        walk_mut::walk_do_while_statement(self, stmt);
        self.single_body(&mut stmt.body);
    }

    fn visit_for_statement(&mut self, stmt: &mut ForStatement<'a>) {
        walk_mut::walk_for_statement(self, stmt);
        self.single_body(&mut stmt.body);
    }

    fn visit_for_in_statement(&mut self, stmt: &mut ForInStatement<'a>) {
        walk_mut::walk_for_in_statement(self, stmt);
        self.single_body(&mut stmt.body);
    }

    fn visit_for_of_statement(&mut self, stmt: &mut ForOfStatement<'a>) {
        walk_mut::walk_for_of_statement(self, stmt);
        self.single_body(&mut stmt.body);
    }

    fn visit_with_statement(&mut self, stmt: &mut WithStatement<'a>) {
        walk_mut::walk_with_statement(self, stmt);
        self.single_body(&mut stmt.body);
    }

    fn visit_function(&mut self, function: &mut Function<'a>, flags: ScopeFlags) {
        walk_mut::walk_function(self, function, flags);
        if let Some(body) = &mut function.body
            && self.original.functions.contains(&function.span)
        {
            let name = function.id.as_ref().map(|id| id.name.as_str());
            body.statements
                .insert(0, self.function_hit(function.span, name));
        }
    }

    fn visit_arrow_function_expression(&mut self, arrow: &mut ArrowFunctionExpression<'a>) {
        let Some(&expression) = self.original.arrows.get(&arrow.span) else {
            walk_mut::walk_arrow_function_expression(self, arrow);
            return;
        };
        if !matches!(arrow.body, ArrowFunctionBody::FunctionBody(_)) {
            let expr = arrow.body.take_in(&self.builder).into_expression();
            let span = expr.span();
            let ret = Statement::new_return_statement(span, Some(expr), &self.builder);
            arrow.body = ArrowFunctionBody::new_function_body(span, [], [ret], &self.builder);
        }
        walk_mut::walk_arrow_function_expression(self, arrow);
        if let ArrowFunctionBody::FunctionBody(body) = &mut arrow.body {
            if let Some(span) = expression {
                body.statements.insert(0, self.hit((self.line(span), None)));
            }
            body.statements
                .insert(0, self.function_hit(arrow.span, None));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use oxc::span::SourceType;

    use crate::compile::{Instrumentation, NativeModules, compile_native};

    #[test]
    fn coverage_uses_original_statement_and_function_lines() {
        let source = r#"import { Text } from "nsh";
export function unused() {
  return 0;
}
export function App(ok: boolean) {
  if (ok) {
    return <Text>{(() => 1)()}</Text>;
  } else {
    return <Text>{2}</Text>;
  }
}
"#;
        let mut points = Vec::new();
        compile_native(
            Path::new("App.tsx"),
            SourceType::tsx(),
            source,
            None,
            Instrumentation::Coverage {
                module: "nsh-coverage:App.tsx",
                points: &mut points,
                allow_top_level_return: false,
            },
            Some("App.tsx"),
            &NativeModules::default(),
            None,
        )
        .unwrap();
        assert_eq!(
            points,
            [
                (3, None),
                (2, Some("unused".to_owned())),
                (7, None),
                (7, Some("(anonymous:7:20)".to_owned())),
                (7, None),
                (9, None),
                (6, None),
                (5, Some("App".to_owned())),
            ]
        );
    }

    #[test]
    fn coverage_excludes_enum_and_namespace_lowering() {
        let source = r#"export enum Color {
  Red,
  Green,
}
export namespace Palette {
  export const red = Color.Red;
  export function pick() {
    return red;
  }
}
"#;
        let mut points = Vec::new();
        compile_native(
            Path::new("palette.ts"),
            SourceType::ts(),
            source,
            None,
            Instrumentation::Coverage {
                module: "nsh-coverage:palette.ts",
                points: &mut points,
                allow_top_level_return: false,
            },
            None,
            &NativeModules::default(),
            None,
        )
        .unwrap();
        points.sort_unstable();
        assert_eq!(points, [(6, None), (7, Some("pick".to_owned())), (8, None)]);
    }

    #[test]
    fn coverage_off_keeps_the_original_compiler_bytes() {
        let compiled = compile_native(
            Path::new("App.tsx"),
            SourceType::tsx(),
            "const value: number = 3;\n",
            None,
            Instrumentation::Build { hot_key: None },
            Some("App.tsx"),
            &NativeModules::default(),
            None,
        )
        .unwrap();
        assert_eq!(compiled.code.as_bytes(), b"const value = 3;\n");
    }

    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
    enum ExpectedPoint {
        Stmt(u32),
        Fn(u32, std::borrow::Cow<'static, str>),
        AnonFn(u32),
    }

    struct ShapeCase {
        name: &'static str,
        source_type: SourceType,
        source: &'static str,
        expected: Vec<ExpectedPoint>,
    }

    fn shape_cases() -> Vec<ShapeCase> {
        use std::borrow::Cow::Borrowed;

        use ExpectedPoint::*;
        vec![
            ShapeCase {
                name: "if_else_braces.ts",
                source_type: SourceType::ts(),
                source: "\
const cond = true;
if (cond) {
  cond;
} else {
  cond;
}
",
                expected: vec![Stmt(1), Stmt(2), Stmt(3), Stmt(5)],
            },
            ShapeCase {
                name: "if_else_no_braces.ts",
                source_type: SourceType::ts(),
                source: "\
let x = 0;
if (x > 1)
  x = 1;
else if (x === 0)
  x = 2;
else
  x = 3;
",
                expected: vec![Stmt(1), Stmt(2), Stmt(3), Stmt(4), Stmt(5), Stmt(7)],
            },
            ShapeCase {
                name: "ternary.ts",
                source_type: SourceType::ts(),
                source: "\
const a = 1;
const b = a > 0
  ? 10
  : 20;
const c = a > 0
  ? () => 1
  : () => 2;
",
                expected: vec![
                    Stmt(1),
                    Stmt(2),
                    Stmt(5),
                    Stmt(6),
                    AnonFn(6),
                    Stmt(7),
                    AnonFn(7),
                ],
            },
            ShapeCase {
                name: "short_circuit.ts",
                source_type: SourceType::ts(),
                source: "\
const flag = true;
const a = flag && 1;
const b = flag || 2;
const c = (flag ? null : 0) ?? (() =>
  3)();
",
                expected: vec![Stmt(1), Stmt(2), Stmt(3), Stmt(4), AnonFn(4), Stmt(5)],
            },
            ShapeCase {
                name: "switch.ts",
                source_type: SourceType::ts(),
                source: "\
const n: number = 1;
switch (n) {
  case 1:
    n + 1;
    break;
  default:
    n + 2;
}
",
                expected: vec![Stmt(1), Stmt(2), Stmt(4), Stmt(5), Stmt(7)],
            },
            ShapeCase {
                name: "loops_label_continue.ts",
                source_type: SourceType::ts(),
                source: "\
let sum = 0;
outer: for (let i = 0; i < 2; i++) {
  for (let j = 0; j < 2; j++)
    if (j === 0) continue outer;
  sum += i;
}
while (sum < 0)
  sum++;
",
                expected: vec![
                    Stmt(1),
                    Stmt(2),
                    Stmt(3),
                    Stmt(4),
                    Stmt(4),
                    Stmt(5),
                    Stmt(7),
                    Stmt(8),
                ],
            },
            ShapeCase {
                name: "try_catch_finally.ts",
                source_type: SourceType::ts(),
                source: "\
let state = 0;
try {
  state = 1;
} catch (err) {
  state = 2;
} finally {
  state = 3;
}
",
                expected: vec![Stmt(1), Stmt(2), Stmt(3), Stmt(5), Stmt(7)],
            },
            ShapeCase {
                name: "async_generator.ts",
                source_type: SourceType::ts(),
                source: "\
async function load(p: Promise<number>) {
  return await p;
}
function* seq() {
  yield 1;
}
const quick = async () =>
  await load(Promise.resolve(2));
",
                expected: vec![
                    Fn(1, Borrowed("load")),
                    Stmt(2),
                    Fn(4, Borrowed("seq")),
                    Stmt(5),
                    Stmt(7),
                    AnonFn(7),
                    Stmt(8),
                ],
            },
            ShapeCase {
                name: "class_members.ts",
                source_type: SourceType::ts(),
                source: "\
class Box {
  count = 1;
  arrow = () =>
    this.count;
  constructor(public label: string) {
    this.count = 2;
  }
  get value() {
    return this.count;
  }
  inc() {
    return this.count + 1;
  }
}
",
                expected: vec![
                    Stmt(1),
                    AnonFn(3),
                    Stmt(4),
                    AnonFn(5),
                    Stmt(6),
                    AnonFn(8),
                    Stmt(9),
                    AnonFn(11),
                    Stmt(12),
                ],
            },
            ShapeCase {
                name: "arrow_expr_body.ts",
                source_type: SourceType::ts(),
                source: "\
const single = (x: number) => x + 1;
const multi = (x: number) =>
  x * 2;
const obj = () => ({ ok: true });
",
                expected: vec![
                    Stmt(1),
                    Stmt(1),
                    AnonFn(1),
                    Stmt(2),
                    AnonFn(2),
                    Stmt(3),
                    Stmt(4),
                    Stmt(4),
                    AnonFn(4),
                ],
            },
            ShapeCase {
                name: "export_default_named.ts",
                source_type: SourceType::ts(),
                source: "\
export default function main() {
  return 42;
}
",
                expected: vec![Fn(1, Borrowed("main")), Stmt(2)],
            },
            ShapeCase {
                name: "export_default_anon.ts",
                source_type: SourceType::ts(),
                source: "\
export default function () {
  return 7;
}
",
                expected: vec![AnonFn(1), Stmt(2)],
            },
            ShapeCase {
                name: "use_strict.ts",
                source_type: SourceType::ts(),
                source: "\
\"use strict\";
export function strictFn() {
  \"use strict\";
  return 1;
}
",
                expected: vec![Fn(2, Borrowed("strictFn")), Stmt(4)],
            },
            ShapeCase {
                name: "jsx_closures.tsx",
                source_type: SourceType::tsx(),
                source: "\
import { Text, View } from \"nsh\";
export function Screen() {
  return (
    <View onPress={() => {
      return 1;
    }}>
      <Text>{(() =>
        2)()}</Text>
    </View>
  );
}
",
                expected: vec![
                    Fn(2, Borrowed("Screen")),
                    Stmt(3),
                    AnonFn(4),
                    Stmt(5),
                    AnonFn(7),
                    Stmt(8),
                ],
            },
            ShapeCase {
                name: "enum_only.ts",
                source_type: SourceType::ts(),
                source: "\
enum Color {
  Red,
  Green = 3,
}
const enum Mode {
  Fast = 1,
  Slow,
}
",
                expected: vec![],
            },
            ShapeCase {
                name: "namespace_only.ts",
                source_type: SourceType::ts(),
                source: "\
namespace Empty {}
export namespace TypesOnly {
  export type Id = string;
  export interface Item {
    id: Id;
  }
}
",
                expected: vec![],
            },
            ShapeCase {
                name: "enum_and_namespace_body.ts",
                source_type: SourceType::ts(),
                source: "\
export enum Kind {
  A,
  B,
}
export namespace Ops {
  export const base = 1;
  export function run() {
    return base;
  }
}
",
                expected: vec![Stmt(6), Fn(7, Borrowed("run")), Stmt(8)],
            },
            ShapeCase {
                name: "call_before_decl.ts",
                source_type: SourceType::ts(),
                source: "\
const result = add(1, 2);
function add(a: number, b: number) {
  return a + b;
}
",
                expected: vec![Stmt(1), Fn(2, Borrowed("add")), Stmt(3)],
            },
        ]
    }

    #[test]
    fn p3_instrumented_points_match_source_lines_and_reparse() {
        use std::borrow::Cow::Owned;

        use oxc::{allocator::Allocator, parser::Parser};

        let modules = NativeModules::default();
        for case in shape_cases() {
            let mut points = Vec::new();
            let module = format!("nsh-coverage:{}", case.name);
            let compiled = compile_native(
                Path::new(case.name),
                case.source_type,
                case.source,
                None,
                Instrumentation::Coverage {
                    module: &module,
                    points: &mut points,
                    allow_top_level_return: false,
                },
                Some(case.name),
                &modules,
                None,
            )
            .unwrap_or_else(|e| panic!("{}: compile failed: {e}", case.name));

            let allocator = Allocator::default();
            let parsed = Parser::new(&allocator, &compiled.code, SourceType::mjs()).parse();
            assert!(
                parsed.diagnostics.is_empty(),
                "{}: instrumented code failed to reparse: {:?}\ncode:\n{}",
                case.name,
                parsed.diagnostics,
                compiled.code
            );

            let mut actual: Vec<ExpectedPoint> = points
                .iter()
                .map(|(line, name)| match name {
                    None => ExpectedPoint::Stmt(*line),
                    Some(n)
                        if n.starts_with(&format!("(anonymous:{line}:")) && n.ends_with(')') =>
                    {
                        ExpectedPoint::AnonFn(*line)
                    }
                    Some(n) => ExpectedPoint::Fn(*line, Owned(n.clone())),
                })
                .collect();
            actual.sort();

            let mut expected = case.expected.clone();
            expected.sort();
            assert_eq!(
                actual, expected,
                "{}: unexpected points: {points:?}",
                case.name
            );

            if case.expected.is_empty() {
                assert!(
                    !compiled.code.contains("nsh-coverage:"),
                    "{}: unexpected coverage import in {}",
                    case.name,
                    compiled.code
                );
            }
            if case.name == "use_strict.ts" {
                assert!(
                    compiled.code.starts_with("\"use strict\";\n"),
                    "directive should stay first:\n{}",
                    compiled.code
                );
            }
            if case.name == "call_before_decl.ts" {
                let import_pos = compiled.code.find("import {").unwrap();
                let call_pos = compiled.code.find("add(1, 2)").unwrap();
                assert!(
                    import_pos < call_pos,
                    "coverage binding import must precede call:\n{}",
                    compiled.code
                );
            }
        }
    }

    #[test]
    fn p4_coverage_off_matches_original_compile_and_bundle_bytes() {
        let modules = NativeModules::default();
        for case in shape_cases() {
            let compiled = compile_native(
                Path::new(case.name),
                case.source_type,
                case.source,
                None,
                Instrumentation::Build { hot_key: None },
                Some(case.name),
                &modules,
                None,
            )
            .unwrap_or_else(|e| panic!("{}: compile_native failed: {e}", case.name));
            let baseline = crate::compile_module(case.name, case.source, &[])
                .unwrap_or_else(|e| panic!("{}: compile_module failed: {e}", case.name));
            assert_eq!(
                compiled.code.as_bytes(),
                baseline.as_bytes(),
                "{}: coverage-off bytes diverged from compile_module",
                case.name
            );
            assert!(
                !compiled.code.contains("__nsh_coverage_")
                    && !compiled.code.contains("nsh-coverage:"),
                "{}: coverage markers leaked when coverage is off:\n{}",
                case.name,
                compiled.code
            );
        }

        let dir = std::env::temp_dir().join(format!("nsh-p4-bundle-{}", std::process::id()));
        let other = std::env::temp_dir().join(format!("nsh-p4-other-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        // Coverage roots are canonical; macOS's temp dir is behind a link.
        let (dir, other) = (dir.canonicalize().unwrap(), other.canonicalize().unwrap());

        let mut app_src = String::from("import { mount, Text } from \"nsh\";\n");
        for (idx, case) in shape_cases().iter().enumerate() {
            let filename = format!("m_{idx}_{}", case.name);
            std::fs::write(dir.join(&filename), case.source).unwrap();
            app_src.push_str(&format!("import \"./{filename}\";\n"));
        }
        app_src.push_str("mount(() => <Text>ok</Text>);\n");
        let entry = dir.join("App.tsx");
        std::fs::write(&entry, app_src).unwrap();

        let options = crate::BundleOptions {
            entry,
            ui_sets: Vec::new(),
            ..Default::default()
        };
        let plain = crate::bundle(&options).unwrap();
        let excluded_cov = crate::bundle_with_coverage(&options, &other).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);

        assert_eq!(plain.code.as_bytes(), excluded_cov.code.as_bytes());
        assert!(!plain.code.contains("__nsh_coverage_"));
        assert!(!plain.code.contains("nsh-coverage:"));
        assert!(!plain.code.contains("__nsh_test_coverage"));
    }
}
