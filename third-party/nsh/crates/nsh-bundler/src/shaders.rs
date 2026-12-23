//! Check complete, static WGSL strings where the JSX compiler recognizes a
//! shader host. Let the runtime compile anything that needs app code.

use std::collections::HashSet;

use nsh_core::shader::{Compile, MAX_SOURCE_BYTES, ShaderError};
use oxc::{
    ast::{
        AstKind,
        ast::{
            BinaryOperator, BindingPattern, Expression, JSXAttributeItem, JSXAttributeName,
            JSXAttributeValue, JSXElementName, JSXOpeningElement, Program,
        },
    },
    semantic::{Semantic, SemanticBuilder},
    span::GetSpan,
};

use crate::jsx::{Compiled, imported_primitives};

/// An invalid static shader found by [`crate::internal::check_jsx`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct InvalidShaderAt {
    /// The module relative to the app directory, with `/` separators.
    pub file: String,
    /// First line of the expression defining the shader, from 1.
    pub line: usize,
    /// Column of that expression, from 1.
    pub column: usize,
    /// The compiler's diagnostic, with positions relative to the WGSL string.
    pub error: ShaderError,
}

pub(crate) fn check(
    program: &Program<'_>,
    file: &str,
    compile: Compile,
    found: &mut Vec<InvalidShaderAt>,
) {
    let mut hosts = imported_primitives(program);
    hosts.retain(|_, host| {
        matches!(
            host,
            Compiled::Host(
                "shader"
                    | "shadereffect"
                    | "shadertransition"
                    | "screeneffect"
                    | "screentransition"
            )
        )
    });
    if hosts.is_empty() {
        return;
    }
    let semantic = SemanticBuilder::new()
        .with_build_nodes(true)
        .build(program)
        .semantic;
    let scopes = semantic.scoping();
    let mut seen = HashSet::new();
    let mut validate = |at: u32, wgsl: &str| {
        if let Err(error) = compile(wgsl) {
            let (line, column) = crate::compile::position(program.source_text, at);
            found.push(InvalidShaderAt {
                file: file.to_owned(),
                line,
                column,
                error,
            });
        }
    };

    for node in semantic.nodes().iter() {
        let AstKind::JSXOpeningElement(tag) = node.kind() else {
            continue;
        };
        let JSXElementName::IdentifierReference(name) = &tag.name else {
            continue;
        };
        if !hosts.contains_key(name.name.as_str())
            || !scopes
                .find_binding(node.scope_id(), name.name)
                .is_some_and(|id| {
                    let flags = scopes.symbol_flags(id);
                    flags.is_import() && !flags.is_type_import()
                })
        {
            continue;
        }
        match source(tag) {
            Some(JSXAttributeValue::StringLiteral(s)) => validate(s.span.start, &s.value),
            Some(JSXAttributeValue::ExpressionContainer(c)) => {
                if let Some(expr) = c.expression.as_expression() {
                    let expr = initializer(&semantic, expr)
                        .unwrap_or(expr)
                        .get_inner_expression();
                    let at = expr.span().start;
                    if seen.insert(at)
                        && let Some(wgsl) = shader_string(&semantic, expr)
                    {
                        validate(at, &wgsl);
                    }
                }
            }
            _ => {}
        }
    }
}

/// A later spread could override the source.
fn source<'a>(tag: &'a JSXOpeningElement<'a>) -> Option<&'a JSXAttributeValue<'a>> {
    for attr in tag.attributes.iter().rev() {
        let JSXAttributeItem::Attribute(a) = attr else {
            return None;
        };
        if let JSXAttributeName::Identifier(name) = &a.name
            && name.name == "source"
        {
            return a.value.as_ref();
        }
    }
    None
}

/// Follow only simple `const` bindings in this module, with lexical scope.
fn initializer<'a>(semantic: &Semantic<'a>, expr: &Expression<'_>) -> Option<&'a Expression<'a>> {
    let Expression::Identifier(id) = expr.get_inner_expression() else {
        return None;
    };
    let scopes = semantic.scoping();
    let symbol = scopes.get_reference(id.reference_id.get()?).symbol_id()?;
    let AstKind::VariableDeclarator(d) = semantic.symbol_declaration(symbol).kind() else {
        return None;
    };
    if scopes.symbol_flags(symbol).is_const_variable()
        && matches!(d.id, BindingPattern::BindingIdentifier(_))
    {
        d.init.as_ref()
    } else {
        None
    }
}

/// Bound both recursion and work, including cyclic references and repeated
/// concatenation of empty strings. Never compile a partially expanded source.
fn shader_string(semantic: &Semantic<'_>, expr: &Expression<'_>) -> Option<String> {
    fn append(
        semantic: &Semantic<'_>,
        expr: &Expression<'_>,
        out: &mut String,
        depth: usize,
        remaining: &mut usize,
    ) -> Option<()> {
        if depth == 0 || *remaining == 0 || out.len() > MAX_SOURCE_BYTES {
            return None;
        }
        *remaining -= 1;
        let mut part =
            |e: &Expression<'_>, out: &mut String| append(semantic, e, out, depth - 1, remaining);
        match expr.get_inner_expression() {
            Expression::Identifier(_) => part(initializer(semantic, expr)?, out)?,
            Expression::StringLiteral(s) => out.push_str(&s.value),
            Expression::TemplateLiteral(t) => {
                for (i, q) in t.quasis.iter().enumerate() {
                    out.push_str(q.value.cooked.as_deref()?);
                    if let Some(e) = t.expressions.get(i) {
                        part(e, out)?;
                    }
                }
            }
            Expression::BinaryExpression(b) if b.operator == BinaryOperator::Addition => {
                part(&b.left, out)?;
                part(&b.right, out)?;
            }
            _ => return None,
        }
        Some(())
    }

    let mut out = String::new();
    append(semantic, expr, &mut out, 64, &mut 4096)?;
    Some(out)
}
