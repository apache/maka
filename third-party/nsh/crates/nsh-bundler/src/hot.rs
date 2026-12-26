//! Hot module replacement: the development bundle format and the
//! component transform.
//!
//! Development bundles keep one CommonJS chunk per module (rolldown
//! `preserveModules`), each wrapped in a factory registered with the hot
//! runtime (`nsh-js` `hot.rs`). An update redefines only the modules whose
//! code changed; the runtime runs them again in the live JS context.
//!
//! The transform makes top-level components (functions with a capitalized
//! name and JSX, other than factories that only return functions) hot: each
//! is registered with `__nsh_hot.component(module, name, fn, signature)`,
//! which returns a stable proxy. The signature changes when the component's
//! own code, or the module's code outside components, changes. Top-level
//! `context()` calls go through `__nsh_hot.context` so contexts keep their
//! identity; top-level `const`s made by `signal()` / `createNavStack()` go
//! through `__nsh_hot.keep`, so a module that runs again keeps their state
//! (and a navigator its screens) while their initializer's code is the same.
//! A function passed to a top-level `mount()` is a component too (named
//! `mount#<n>`), so the hot runtime can keep the mounted tree.

use std::{
    collections::{HashMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
};

use oxc::{
    allocator::{Allocator, ArenaVec},
    ast::{
        ast::{
            Argument, ArrowFunctionBody, ArrowFunctionExpression, AssignmentOperator,
            AssignmentTarget, BindingPattern, Declaration, ExportDefaultDeclarationKind,
            Expression, Function, IdentifierName, JSXElement, JSXFragment, Program, Statement,
            VariableDeclaration, VariableDeclarationKind, VariableDeclarator,
        },
        builder::AstBuilder,
    },
    ast_visit::{Visit, VisitMut, walk, walk_mut},
    span::{GetSpan, SPAN, Span},
    syntax::scope::ScopeFlags,
};

/// Name of the hot runtime global.
const HOT: &str = "__nsh_hot";

/// The global call standing for a top-level `await` while rolldown makes
/// CommonJS, which has no top-level await: the hot bundle puts the `await`
/// back and makes the module's factory async ([`crate::bundle`]).
pub(crate) const AWAIT: &str = "__nsh_await";

/// The last argument of an [`AWAIT`] call, marking where it ends.
pub(crate) const AWAIT_END: &str = "__nsh_await_";

/// Calls whose top-level `const` results keep their state across runs of
/// their module (`__nsh_hot.keep`).
const KEPT: &[&str] = &["signal", "createNavStack"];

/// Whether a node contains JSX.
#[derive(Default)]
struct HasJsx(bool);

impl<'a> Visit<'a> for HasJsx {
    fn visit_jsx_element(&mut self, _: &JSXElement<'a>) {
        self.0 = true;
    }

    fn visit_jsx_fragment(&mut self, _: &JSXFragment<'a>) {
        self.0 = true;
    }
}

pub(crate) fn is_component_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_uppercase())
}

fn function_has_jsx(f: &Function<'_>) -> bool {
    let mut v = HasJsx::default();
    v.visit_function(f, ScopeFlags::empty());
    v.0
}

fn arrow_has_jsx(f: &ArrowFunctionExpression<'_>) -> bool {
    let mut v = HasJsx::default();
    v.visit_arrow_function_expression(f);
    v.0
}

fn expression_has_jsx(e: &Expression<'_>) -> bool {
    let mut v = HasJsx::default();
    v.visit_expression(e);
    v.0
}

/// Whether `f` is a component body: it contains JSX, and is not a component
/// factory or higher-order function whose own body has no JSX and only
/// returns functions.
pub(crate) fn is_component_function(f: &Function<'_>) -> bool {
    function_has_jsx(f) && !function_returns_only_functions(f)
}

/// Whether `f` is an arrow component body ([`is_component_function`]).
pub(crate) fn is_component_arrow(f: &ArrowFunctionExpression<'_>) -> bool {
    arrow_has_jsx(f) && !arrow_returns_only_functions(f)
}

fn function_returns_only_functions(f: &Function<'_>) -> bool {
    let Some(body) = &f.body else {
        return false;
    };
    let mut locals = Locals::default();
    for item in &f.params.items {
        reject_pattern(&item.pattern, &mut locals.bindings);
    }
    locals.hoist_functions(&body.statements);
    walk::walk_function(&mut locals, f, ScopeFlags::empty());

    let mut check = CheckOwn::new(&locals.bindings);
    walk::walk_function(&mut check, f, ScopeFlags::empty());
    !check.has_jsx && check.returns > 0 && !check.non_fn_return
}

fn arrow_returns_only_functions(f: &ArrowFunctionExpression<'_>) -> bool {
    let mut locals = Locals::default();
    for item in &f.params.items {
        reject_pattern(&item.pattern, &mut locals.bindings);
    }
    if let ArrowFunctionBody::FunctionBody(body) = &f.body {
        locals.hoist_functions(&body.statements);
    }
    walk::walk_arrow_function_expression(&mut locals, f);

    let mut check = CheckOwn::new(&locals.bindings);
    walk::walk_arrow_function_expression(&mut check, f);
    match &f.body {
        ArrowFunctionBody::FunctionBody(_) => {
            !check.has_jsx && check.returns > 0 && !check.non_fn_return
        }
        body => {
            !check.has_jsx
                && body
                    .as_expression()
                    .is_some_and(|expr| is_returned_function(expr, &locals.bindings))
        }
    }
}

/// Local bindings declared in a function's own scope (stopping at nested
/// functions): `true` when known to hold a function and never reassigned.
#[derive(Default)]
struct Locals {
    in_var_stmt: bool,
    bindings: HashMap<String, bool>,
}

impl Locals {
    fn hoist_functions(&mut self, stmts: &[Statement<'_>]) {
        for stmt in stmts {
            if let Statement::FunctionDeclaration(f) = stmt
                && f.body.is_some()
                && let Some(id) = &f.id
            {
                self.bindings.entry(id.name.to_string()).or_insert(true);
            }
        }
    }
}

impl<'a> Visit<'a> for Locals {
    fn visit_function(&mut self, _: &Function<'a>, _: ScopeFlags) {}

    fn visit_arrow_function_expression(&mut self, _: &ArrowFunctionExpression<'a>) {}

    fn visit_block_statement(&mut self, block: &oxc::ast::ast::BlockStatement<'a>) {
        self.hoist_functions(&block.body);
        walk::walk_block_statement(self, block);
    }

    fn visit_statement(&mut self, stmt: &Statement<'a>) {
        if let Statement::VariableDeclaration(v) = stmt {
            let prev = std::mem::replace(&mut self.in_var_stmt, true);
            walk::walk_statement(self, stmt);
            self.in_var_stmt = prev;
            for decl in &v.declarations {
                if v.kind == VariableDeclarationKind::Const
                    && let BindingPattern::BindingIdentifier(id) = &decl.id
                    && let Some(init) = &decl.init
                    && is_returned_function(init, &self.bindings)
                {
                    self.bindings.entry(id.name.to_string()).or_insert(true);
                } else {
                    reject_pattern(&decl.id, &mut self.bindings);
                }
            }
        } else {
            walk::walk_statement(self, stmt);
        }
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if !self.in_var_stmt {
            reject_pattern(&it.id, &mut self.bindings);
        }
        walk::walk_variable_declarator(self, it);
    }

    fn visit_assignment_target(&mut self, it: &AssignmentTarget<'a>) {
        if let AssignmentTarget::AssignmentTargetIdentifier(id) = it {
            self.bindings.insert(id.name.to_string(), false);
        }
        walk::walk_assignment_target(self, it);
    }
}

/// Checks a function's own body (stopping at nested functions) for JSX and
/// `return` statements.
struct CheckOwn<'l> {
    locals: &'l HashMap<String, bool>,
    has_jsx: bool,
    returns: usize,
    non_fn_return: bool,
}

impl<'l> CheckOwn<'l> {
    fn new(locals: &'l HashMap<String, bool>) -> Self {
        Self {
            locals,
            has_jsx: false,
            returns: 0,
            non_fn_return: false,
        }
    }
}

impl<'a> Visit<'a> for CheckOwn<'_> {
    fn visit_jsx_element(&mut self, _: &JSXElement<'a>) {
        self.has_jsx = true;
    }

    fn visit_jsx_fragment(&mut self, _: &JSXFragment<'a>) {
        self.has_jsx = true;
    }

    fn visit_function(&mut self, _: &Function<'a>, _: ScopeFlags) {}

    fn visit_arrow_function_expression(&mut self, _: &ArrowFunctionExpression<'a>) {}

    fn visit_return_statement(&mut self, ret: &oxc::ast::ast::ReturnStatement<'a>) {
        self.returns += 1;
        if !ret
            .argument
            .as_ref()
            .is_some_and(|expr| is_returned_function(expr, self.locals))
        {
            self.non_fn_return = true;
        }
        walk::walk_return_statement(self, ret);
    }
}

fn reject_pattern(pattern: &BindingPattern<'_>, locals: &mut HashMap<String, bool>) {
    match pattern {
        BindingPattern::BindingIdentifier(id) => {
            locals.insert(id.name.to_string(), false);
        }
        BindingPattern::AssignmentPattern(a) => reject_pattern(&a.left, locals),
        BindingPattern::ObjectPattern(o) => {
            for p in &o.properties {
                reject_pattern(&p.value, locals);
            }
            if let Some(rest) = &o.rest {
                reject_pattern(&rest.argument, locals);
            }
        }
        BindingPattern::ArrayPattern(a) => {
            for el in a.elements.iter().flatten() {
                reject_pattern(el, locals);
            }
            if let Some(rest) = &a.rest {
                reject_pattern(&rest.argument, locals);
            }
        }
    }
}

fn is_returned_function(expr: &Expression<'_>, locals: &HashMap<String, bool>) -> bool {
    match expr.get_inner_expression() {
        Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_) => true,
        Expression::Identifier(id) => locals.get(id.name.as_str()).copied().unwrap_or(false),
        Expression::SequenceExpression(s) => s
            .expressions
            .last()
            .is_some_and(|last| is_returned_function(last, locals)),
        Expression::ConditionalExpression(c) => {
            is_returned_function(&c.consequent, locals)
                && is_returned_function(&c.alternate, locals)
        }
        _ => false,
    }
}

fn hash(parts: &[&str]) -> String {
    let mut h = DefaultHasher::new();
    for p in parts {
        p.hash(&mut h);
    }
    format!("{:016x}", h.finish())
}

/// What to wrap, found in a first pass over the top-level statements.
enum Target {
    /// `function Name() {}` (possibly exported) at statement `index`: assign
    /// the proxy after it.
    Function {
        index: usize,
        name: String,
        span: Span,
    },
    /// `const Name = () => …` / `function () {…}` at statement `index`,
    /// declarator `declarator`.
    Arrow {
        index: usize,
        declarator: usize,
        name: String,
        span: Span,
    },
    /// `const Name = context(…)`.
    Context {
        index: usize,
        declarator: usize,
        name: String,
    },
    /// `const name = signal(…)` (a [`KEPT`] call).
    Keep {
        index: usize,
        declarator: usize,
        name: String,
        span: Span,
    },
    /// `mount(() => …)`: the function, argument 0 of the call at
    /// statement `index`, the `n`th such call of the module.
    Mount { index: usize, n: usize, span: Span },
}

fn callee<'a>(e: &'a Expression<'_>) -> Option<&'a str> {
    match e {
        Expression::CallExpression(call) => match &call.callee {
            Expression::Identifier(c) => Some(c.name.as_str()),
            _ => None,
        },
        _ => None,
    }
}

fn variable_targets(index: usize, v: &VariableDeclaration<'_>, out: &mut Vec<Target>) {
    for (d, decl) in v.declarations.iter().enumerate() {
        let BindingPattern::BindingIdentifier(id) = &decl.id else {
            continue;
        };
        let name = id.name.as_str();
        let Some(init) = &decl.init else { continue };
        match init {
            Expression::ArrowFunctionExpression(f)
                if is_component_name(name) && is_component_arrow(f) =>
            {
                out.push(Target::Arrow {
                    index,
                    declarator: d,
                    name: name.to_owned(),
                    span: decl.span,
                });
            }
            Expression::FunctionExpression(f)
                if is_component_name(name) && is_component_function(f) =>
            {
                out.push(Target::Arrow {
                    index,
                    declarator: d,
                    name: name.to_owned(),
                    span: decl.span,
                });
            }
            _ if callee(init) == Some("context") => {
                out.push(Target::Context {
                    index,
                    declarator: d,
                    name: name.to_owned(),
                });
            }
            _ if v.kind == VariableDeclarationKind::Const
                && callee(init).is_some_and(|c| KEPT.contains(&c)) =>
            {
                out.push(Target::Keep {
                    index,
                    declarator: d,
                    name: name.to_owned(),
                    span: init.span(),
                });
            }
            _ => {}
        }
    }
}

fn function_target(index: usize, f: &Function<'_>, out: &mut Vec<Target>) {
    if let Some(id) = &f.id
        && is_component_name(&id.name)
        && is_component_function(f)
    {
        out.push(Target::Function {
            index,
            name: id.name.to_string(),
            span: f.span,
        });
    }
}

/// `mount(() => …)` / `mount(function () {…})` at statement `index`.
fn mount_target(index: usize, statement: &Statement<'_>, n: &mut usize, out: &mut Vec<Target>) {
    let Statement::ExpressionStatement(e) = statement else {
        return;
    };
    let Expression::CallExpression(call) = &e.expression else {
        return;
    };
    if !matches!(&call.callee, Expression::Identifier(c) if c.name == "mount") {
        return;
    }
    let Some(arg) = call.arguments.first().and_then(Argument::as_expression) else {
        return;
    };
    if matches!(
        arg,
        Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_)
    ) && expression_has_jsx(arg)
    {
        out.push(Target::Mount {
            index,
            n: *n,
            span: arg.span(),
        });
        *n += 1;
    }
}

/// Makes the components and contexts of `program` hot. `key` identifies the
/// module across builds (its path relative to the app root); `source` is
/// the text the program was parsed from.
pub(crate) fn transform<'a>(
    allocator: &'a Allocator,
    program: &mut Program<'a>,
    source: &str,
    key: &str,
) {
    let mut targets = Vec::new();
    let mut mounts = 0;
    for (index, statement) in program.body.iter().enumerate() {
        match statement {
            Statement::ExpressionStatement(_) => {
                mount_target(index, statement, &mut mounts, &mut targets);
            }
            Statement::FunctionDeclaration(f) => function_target(index, f, &mut targets),
            Statement::VariableDeclaration(v) => variable_targets(index, v, &mut targets),
            Statement::ExportDeclaration(e) => match &e.declaration {
                Declaration::FunctionDeclaration(f) => function_target(index, f, &mut targets),
                Declaration::VariableDeclaration(v) => variable_targets(index, v, &mut targets),
                _ => {}
            },
            Statement::ExportDefaultDeclaration(e) => {
                if let ExportDefaultDeclarationKind::FunctionDeclaration(f) = &e.declaration {
                    function_target(index, f, &mut targets);
                }
            }
            _ => {}
        }
    }
    if targets.is_empty() {
        return;
    }

    // Signatures: a component's own code plus the module's code outside
    // components (what its closure may capture).
    let mut spans: Vec<Span> = targets
        .iter()
        .filter_map(|t| match t {
            Target::Function { span, .. }
            | Target::Arrow { span, .. }
            | Target::Mount { span, .. } => Some(*span),
            Target::Context { .. } | Target::Keep { .. } => None,
        })
        .collect();
    spans.sort_by_key(|s| s.start);
    let mut rest = Vec::new();
    let mut at = 0;
    for s in &spans {
        rest.push(source.get(at..s.start as usize).unwrap_or_default());
        at = s.end as usize;
    }
    rest.push(source.get(at..).unwrap_or_default());
    let rest = hash(&rest);
    let signature = |span: Span| {
        hash(&[
            source
                .get(span.start as usize..span.end as usize)
                .unwrap_or_default(),
            &rest,
        ])
    };

    let b = AstBuilder::new(allocator);
    let str = |s: &str| allocator.alloc_str(s);
    let call = |method: &str, args: Vec<Expression<'a>>| -> Expression<'a> {
        let callee = Expression::new_static_member_expression(
            SPAN,
            Expression::new_identifier(SPAN, str(HOT), &b),
            IdentifierName::new(SPAN, str(method), &b),
            false,
            &b,
        );
        let args = ArenaVec::from_iter_in(args.into_iter().map(Argument::from), &b);
        Expression::new_call_expression(SPAN, callee, None, args, false, &b)
    };
    let string = |s: &str| Expression::new_string_literal(SPAN, str(s), None, &b);

    // Insertions after statements, applied back to front.
    let mut after: Vec<(usize, Statement<'a>)> = Vec::new();
    for target in targets {
        match target {
            Target::Function { index, name, span } => {
                let proxy = call(
                    "component",
                    vec![
                        string(key),
                        string(&name),
                        Expression::new_identifier(SPAN, str(&name), &b),
                        string(&signature(span)),
                    ],
                );
                let assign = Expression::new_assignment_expression(
                    SPAN,
                    AssignmentOperator::Assign,
                    AssignmentTarget::new_assignment_target_identifier(SPAN, str(&name), &b),
                    proxy,
                    &b,
                );
                after.push((index, Statement::new_expression_statement(SPAN, assign, &b)));
            }
            Target::Arrow {
                index,
                declarator,
                name,
                span,
            } => {
                let sig = signature(span);
                wrap_init(&mut program.body[index], declarator, |init| {
                    call(
                        "component",
                        vec![string(key), string(&name), init, string(&sig)],
                    )
                });
            }
            Target::Context {
                index,
                declarator,
                name,
            } => {
                wrap_init(&mut program.body[index], declarator, |init| {
                    call("context", vec![string(key), string(&name), init])
                });
            }
            Target::Keep {
                index,
                declarator,
                name,
                span,
            } => {
                // The initializer's own code: an edit to it starts afresh.
                let sig = hash(&[source
                    .get(span.start as usize..span.end as usize)
                    .unwrap_or_default()]);
                wrap_init(&mut program.body[index], declarator, |init| {
                    call("keep", vec![string(key), string(&name), string(&sig), init])
                });
            }
            Target::Mount { index, n, span } => {
                let sig = signature(span);
                let Statement::ExpressionStatement(e) = &mut program.body[index] else {
                    continue;
                };
                let Expression::CallExpression(c) = &mut e.expression else {
                    continue;
                };
                let Some(first) = c.arguments.first_mut() else {
                    continue;
                };
                let placeholder = Argument::from(Expression::new_null_literal(SPAN, &b));
                let f = std::mem::replace(first, placeholder).into_expression();
                *first = Argument::from(call(
                    "component",
                    vec![string(key), string(&format!("mount#{n}")), f, string(&sig)],
                ));
            }
        }
    }
    after.sort_by_key(|(index, _)| std::cmp::Reverse(*index));
    for (index, statement) in after {
        program.body.insert(index + 1, statement);
    }
}

/// Replaces each top-level `await x` of `program` (not inside a function)
/// with `__nsh_await(x, __nsh_await_)` ([`AWAIT`], [`AWAIT_END`]).
pub(crate) fn defer_awaits<'a>(allocator: &'a Allocator, program: &mut Program<'a>) {
    struct Defer<'a> {
        b: AstBuilder<'a>,
        name: &'a str,
        end: &'a str,
    }
    impl<'a> VisitMut<'a> for Defer<'a> {
        fn visit_expression(&mut self, e: &mut Expression<'a>) {
            walk_mut::walk_expression(self, e);
            if let Expression::AwaitExpression(a) = e {
                let span = a.span;
                let null = Expression::new_null_literal(SPAN, &self.b);
                let argument = std::mem::replace(&mut a.argument, null);
                let callee = Expression::new_identifier(SPAN, self.name, &self.b);
                let end = Expression::new_identifier(SPAN, self.end, &self.b);
                let args = [Argument::from(argument), Argument::from(end)];
                let args = ArenaVec::from_iter_in(args, &self.b);
                *e = Expression::new_call_expression(span, callee, None, args, false, &self.b);
            }
        }
        // Their `await`s are not at the top level.
        fn visit_function(&mut self, _: &mut Function<'a>, _: oxc::syntax::scope::ScopeFlags) {}
        fn visit_arrow_function_expression(&mut self, _: &mut ArrowFunctionExpression<'a>) {}
    }
    Defer {
        b: AstBuilder::new(allocator),
        name: allocator.alloc_str(AWAIT),
        end: allocator.alloc_str(AWAIT_END),
    }
    .visit_program(program);
}

/// Replaces the initializer of declarator `declarator` of the variable
/// declaration in `statement` with `wrap(initializer)`.
fn wrap_init<'a>(
    statement: &mut Statement<'a>,
    declarator: usize,
    wrap: impl FnOnce(Expression<'a>) -> Expression<'a>,
) {
    let declaration = match statement {
        Statement::VariableDeclaration(v) => v,
        Statement::ExportDeclaration(e) => match &mut e.declaration {
            Declaration::VariableDeclaration(v) => v,
            _ => return,
        },
        _ => return,
    };
    let Some(d) = declaration.declarations.get_mut(declarator) else {
        return;
    };
    if let Some(init) = d.init.take() {
        let span = init.span();
        let mut wrapped = wrap(init);
        if let Expression::CallExpression(c) = &mut wrapped {
            // Errors in the wrapper point at the component.
            c.span = span;
        }
        d.init = Some(wrapped);
    }
}

#[cfg(test)]
mod tests {
    use oxc::{allocator::Allocator, codegen::Codegen, parser::Parser, span::SourceType};

    use super::*;

    fn transformed(source: &str) -> String {
        let allocator = Allocator::default();
        let mut program = Parser::new(&allocator, source, SourceType::tsx())
            .parse()
            .program;
        transform(&allocator, &mut program, source, "App.tsx");
        Codegen::new().build(&program).code
    }

    fn has_component(code: &str, name: &str) -> bool {
        code.contains(&format!("__nsh_hot.component(\"App.tsx\", \"{name}\","))
    }

    #[test]
    fn component_factories_are_not_wrapped_as_components() {
        let code = transformed(
            r#"import { mount, Text, View } from "nsh";
function Speaker(name: string) {
  return (props: { line: string }) => <Text>{`${name}: ${props.line}`}</Text>;
}
export const ArrowSpeaker = (name: string) => (props: { line: string }) => <Text>{`${name}: ${props.line}`}</Text>;
const ExprSpeaker = function (name: string) {
  return function (props: { line: string }) {
    return <Text>{`${name}: ${props.line}`}</Text>;
  };
};
function LocalConst(name: string) {
  const Inner = (props: { line: string }) => <Text>{`${name}: ${props.line}`}</Text>;
  return Inner;
}
function LocalFn(name: string) {
  function Inner(props: { line: string }) {
    return <Text>{`${name}: ${props.line}`}</Text>;
  }
  return Inner;
}
export function WithBox(Comp: any) {
  return (props: any) => <View><Comp {...props} /></View>;
}
function Pick(loud: boolean) {
  return loud
    ? ((props: { line: string }) => <Text>{props.line}</Text>) as any
    : (props: { line: string }) => <View><Text>{props.line}</Text></View>;
}
const Mio = Speaker("Mio");
mount(() => <Mio line="hello" />);
"#,
        );
        for factory in [
            "Speaker",
            "ArrowSpeaker",
            "ExprSpeaker",
            "LocalConst",
            "LocalFn",
            "WithBox",
            "Pick",
            "Mio",
        ] {
            assert!(!has_component(&code, factory), "{factory} in:\n{code}");
        }
        assert!(has_component(&code, "mount#0"), "{code}");
    }

    #[test]
    fn components_with_jsx_callbacks_stay_hot_components() {
        let code = transformed(
            r#"import { Text, View } from "nsh";
function EachItems(props: { xs: string[] }) {
  return <Each of={props.xs}>{(x) => <Text>{x}</Text>}</Each>;
}
function MappedItems(props: { xs: string[] }) {
  return props.xs.map((x) => <Text>{x}</Text>);
}
export const ArrowMapped = (props: { xs: string[] }) => props.xs.map((x) => <Text>{x}</Text>);
function Gate(props: { show: boolean }) {
  if (!props.show) return null;
  return <Text>on</Text>;
}
function PartialAccessor(props: { show: boolean }) {
  if (!props.show) return null;
  return () => <Text>on</Text>;
}
function StatefulAccessor(props: { label: string }) {
  const head = <Text>{props.label}</Text>;
  return () => <View>{head}</View>;
}
"#,
        );
        for component in [
            "EachItems",
            "MappedItems",
            "ArrowMapped",
            "Gate",
            "PartialAccessor",
            "StatefulAccessor",
        ] {
            assert!(has_component(&code, component), "{component} in:\n{code}");
        }
    }
}
