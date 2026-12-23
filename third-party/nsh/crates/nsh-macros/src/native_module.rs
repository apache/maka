//! `#[native_module("gallery/native")]`: the UI set of an app's crate
//! (`nsh.json` `"rust"`), which the workspace nsh generates for the app
//! (`nsh-cli` `rust_app.rs`) finds by a fixed name.

use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{quote, quote_spanned};
use syn::{
    FnArg, Item, ItemFn, LitStr, ReturnType,
    ext::IdentExt,
    spanned::Spanned,
    visit::{self, Visit},
};

/// The entry the generated workspace calls
/// (`app_<package>::__nsh_native_module()`); keep in sync with
/// `rust_app.rs`.
const ENTRY: &str = "__nsh_native_module";

/// The public function that makes the set, at the crate's root, for tests
/// and other Rust code (`my_app_native::registry()`, as
/// `nsh_base::registry()`).
const PUBLIC: &str = "registry";

/// The hidden entry that lists the parts of the set of the crate, or none
/// when `#[native_module]` did not split its function: nsh's describe
/// program compares the set they make with [`PUBLIC`]'s; keep in sync with
/// `rust_app.rs`.
const SPLIT: &str = "__nsh_native_module_split";

/// The prefix of the hidden function of each part of a set
/// ([`parts`]), by the part's name, which nsh's generated web runtime
/// gates one by one (`app::__nsh_native_part_Button`), so a gate links
/// only its part's code; keep in sync with `rust_app.rs`.
const PART: &str = "__nsh_native_part_";

/// The hidden constant naming the crate that defines the set
/// (`nsh_core::element::SetCrate`), for runners that make the set by hand
/// from its parts.
const CRATE: &str = "__NSH_NATIVE_MODULE_CRATE";

/// The crate the attribute expands in, as a `SetCrate`: `env!` reads
/// Cargo's variables when that crate compiles, so a set reports the crate
/// and version that define it, not those of the crate that links it.
fn set_crate() -> TokenStream2 {
    quote! {
        ::nsh_core::element::SetCrate::new(
            ::core::env!("CARGO_PKG_NAME"),
            ::core::env!("CARGO_PKG_VERSION"),
        )
    }
}

pub(crate) fn expand(specifier: LitStr, item: ItemFn) -> syn::Result<TokenStream2> {
    check_specifier(&specifier.value()).map_err(|e| syn::Error::new(specifier.span(), e))?;
    let sig = &item.sig;
    if let Some(token) = sig
        .constness
        .map(|t| t.span())
        .or(sig.asyncness.map(|t| t.span()))
    {
        return Err(syn::Error::new(
            token,
            "`#[native_module]` takes a plain `fn(registry: &mut Registry)`",
        ));
    }
    if !sig.generics.params.is_empty() || sig.generics.where_clause.is_some() {
        return Err(syn::Error::new(
            sig.generics.span(),
            "`#[native_module]`'s function is not generic",
        ));
    }
    let mut inputs = sig.inputs.iter();
    match (inputs.next(), inputs.next()) {
        (Some(FnArg::Typed(_)), None) => {}
        (Some(FnArg::Receiver(r)), _) => {
            return Err(syn::Error::new(
                r.span(),
                "`#[native_module]` goes on a free function: `fn native(registry: &mut Registry)`",
            ));
        }
        _ => {
            return Err(syn::Error::new(
                sig.inputs.span(),
                "`#[native_module]`'s function takes one parameter: `registry: &mut Registry`",
            ));
        }
    }
    if let ReturnType::Type(_, ty) = &sig.output {
        return Err(syn::Error::new(
            ty.span(),
            "`#[native_module]`'s function returns nothing: it registers into `registry`",
        ));
    }
    let ident = &sig.ident;
    // Spanned at the attribute: a second `#[native_module]` in the crate
    // fails as "the name `__nsh_native_module` is defined multiple times"
    // there.
    let span = Span::call_site();
    let entry = syn::Ident::new(ENTRY, span);
    let ui = quote!(::nsh_core::element);
    // The generated workspace calls `app_<package>::__nsh_native_module`,
    // so the entry has to be at the crate's root. A glob in a block shadows
    // the names of the module around it: in a module of its own,
    // `crate::*` finds the entry when it is at the root, the fallback says
    // where it goes when not.
    let at_root = quote_spanned! {span=>
        const _: () = {
            mod __nsh_native_module_at_root {
                #[allow(unused_imports)]
                use #ui::__private::native_module_not_at_root as #entry;

                #[allow(dead_code)]
                fn check() -> #ui::Registry {
                    #[allow(unused_imports)]
                    use crate::*;
                    #entry()
                }
            }
        };
    };
    let public = syn::Ident::new(PUBLIC, span);
    let doc = format!(
        " The crate's UI set: what TSX imports as `{}` (`#[native_module]` on `{ident}`), as \
         `nsh` serves it: what tests run next to nsh's own sets (`nsh_base::registry()`).",
        specifier.value()
    );
    let parts = parts(&specifier, &item);
    let krate = syn::Ident::new(CRATE, span);
    let set_crate = set_crate();
    Ok(quote! {
        #item
        #parts

        /// The crate that defines the crate's UI set, for a set made by
        /// hand from its parts (`Registry::defined_by`).
        #[doc(hidden)]
        pub const #krate: #ui::SetCrate = #set_crate;

        #[doc = #doc]
        pub fn #public() -> #ui::Registry {
            let mut registry = #ui::Registry::ui_set(#specifier);
            registry.defined_by(#set_crate);
            #ident(&mut registry);
            registry
        }

        /// The app's UI set, which nsh's generated workspace calls
        /// (`#[native_module]`).
        #[doc(hidden)]
        pub fn #entry() -> #ui::Registry {
            #public()
        }

        #at_root
    })
}

/// The parts of the set of `item`, for a TSX app's web runtime: each
/// statement of its body that registers on its parameter through a chain
/// of the registry's own methods (`registry.register::<Button>();`,
/// `registry.register::<A>().module::<M>();`) gives each component it
/// registers a hidden function of its own, a part, and the rest of the
/// body (the chains' other calls among it, in order) one more, `__set`,
/// which any import of the set keeps: nsh's generated web runtime gates
/// each part on its own (`app::__nsh_native_part_Button`), so the app
/// links only the components it imports. A component registered any other
/// way (in a loop, a block, a helper function, under an attribute) is in
/// `__set`. A body the split could change the meaning of ([`split_body`])
/// is not split. [`SPLIT`] lists the parts for nsh's describe program,
/// which keeps them only when the set they make registers what the
/// function does; `registry()` runs the function as written.
fn parts(specifier: &LitStr, item: &ItemFn) -> TokenStream2 {
    let span = Span::call_site();
    let ui = quote!(::nsh_core::element);
    let split_entry = syn::Ident::new(SPLIT, span);
    let listed = quote!(::core::option::Option<#ui::description::Split>);
    let Some(split) = split_body(item) else {
        return quote! {
            /// The parts of the crate's UI set, for nsh's describe program:
            /// `#[native_module]` did not split its function.
            #[doc(hidden)]
            pub fn #split_entry() -> #listed {
                ::core::option::Option::None
            }
        };
    };
    let Split {
        param,
        uses,
        rest,
        components,
    } = split;
    // The function's own lints hold for its statements wherever they go.
    let lints = lint_attrs(&item.attrs);
    // Each part repeats the body's `use`s, which some parts do not need.
    let unused_imports = (!uses.is_empty()).then(|| quote!(unused_imports,));
    // Each part records the crate, so a set made of any of them (a web
    // runtime adds them as their gates run) reports it.
    let set_crate = set_crate();
    let mut names: Vec<String> = Vec::new();
    let mut fns = Vec::new();
    let mut parts = Vec::new();
    if !rest.is_empty() {
        let set_fn = syn::Ident::new(&format!("{PART}__set"), span);
        // The function warns of the user's own unused code; the parameter
        // may be used only under a `cfg` that is off.
        fns.push(quote! {
            #[doc(hidden)]
            #(#lints)*
            #[allow(#unused_imports unused_variables, reason = "made by `#[native_module]`")]
            pub fn #set_fn(#param: &mut #ui::Registry) {
                #param.defined_by(#set_crate);
                #(#uses)*
                #(#rest)*
            }
        });
        parts.push(("__set".to_owned(), set_fn));
    }
    for (ty, at) in &components {
        let base = type_name(ty);
        let mut name = base.clone();
        let mut n = 1;
        while names.contains(&name) || name == "__set" {
            n += 1;
            name = format!("{base}_{n}");
        }
        names.push(name.clone());
        let part_fn = syn::Ident::new(&format!("{PART}{name}"), span);
        // At the call as written: a panic of `register` (a component
        // registered twice) names the user's line.
        let register = quote_spanned!(*at=> #param.register::<#ty>(););
        fns.push(quote! {
            #[doc(hidden)]
            #(#lints)*
            #[allow(#unused_imports non_snake_case, reason = "made by `#[native_module]`")]
            pub fn #part_fn(#param: &mut #ui::Registry) {
                #param.defined_by(#set_crate);
                #(#uses)*
                #register
            }
        });
        parts.push((name, part_fn));
    }
    let (names, part_fns): (Vec<String>, Vec<syn::Ident>) = parts.into_iter().unzip();
    quote! {
        #(#fns)*

        /// The parts of the crate's UI set, `__set` first: nsh's describe
        /// program compares the set they make with `registry()`'s.
        #[doc(hidden)]
        pub fn #split_entry() -> #listed {
            const PARTS: &[(&str, fn(&mut #ui::Registry))] = &[#((#names, #part_fns)),*];
            ::core::option::Option::Some((#specifier, PARTS))
        }
    }
}

/// The lint attributes of `attrs` (`allow`, `warn`, `deny`, `forbid`,
/// `expect`, and `cfg_attr`s of them), for the parts made of the function
/// they are on: an `expect` is an `allow` there, as a part may not have
/// what the function has, and a `forbid` is a `deny`, as a part allows
/// lints of the code the macro adds (the function keeps its `forbid`).
fn lint_attrs(attrs: &[syn::Attribute]) -> Vec<syn::Attribute> {
    /// `meta` as a part's lint attribute, if it is one.
    fn lint(meta: &syn::Meta) -> Option<syn::Meta> {
        let path = meta.path();
        let to = if path.is_ident("expect") {
            Some(quote::format_ident!("allow", span = path.span()))
        } else if path.is_ident("forbid") {
            Some(quote::format_ident!("deny", span = path.span()))
        } else {
            None
        };
        if let Some(to) = to {
            let syn::Meta::List(list) = meta else {
                return None;
            };
            let mut list = list.clone();
            list.path = to.into();
            return Some(syn::Meta::List(list));
        }
        ["allow", "warn", "deny"]
            .iter()
            .any(|l| path.is_ident(l))
            .then(|| meta.clone())
    }
    attrs
        .iter()
        .filter(|a| matches!(a.style, syn::AttrStyle::Outer))
        .filter_map(|attr| {
            if attr.path().is_ident("cfg_attr") {
                let (cfg, metas) = attr
                    .parse_args_with(|input: syn::parse::ParseStream| {
                        let cfg: syn::Meta = input.parse()?;
                        input.parse::<syn::Token![,]>()?;
                        let metas = syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated(input)?;
                        Ok((cfg, metas))
                    })
                    .ok()?;
                let metas: Vec<syn::Meta> = metas.iter().filter_map(lint).collect();
                return (!metas.is_empty())
                    .then(|| syn::parse_quote_spanned!(attr.span()=> #[cfg_attr(#cfg, #(#metas),*)]));
            }
            let meta = lint(&attr.meta)?;
            Some(syn::parse_quote_spanned!(attr.span()=> #[#meta]))
        })
        .collect()
}

/// A body [`split_body`] splits: its parameter, its `use`s (each part
/// repeats them), its statements left for `__set` and the components it
/// registers directly, in order, each with the span of its `register`.
struct Split {
    param: syn::Ident,
    uses: Vec<syn::Stmt>,
    rest: Vec<syn::Stmt>,
    components: Vec<(syn::Type, Span)>,
}

/// The methods of the registry that register into it and return it
/// (`Registry`'s, and those nsh's crates add to it): a statement of a
/// chain of them on the parameter is split ([`chain`]). Keep in sync
/// with `Registry`.
const CHAIN: &[&str] = &[
    "register",
    "module",
    "class",
    "reexport",
    "submodule",
    "native_values",
    "assets",
    "assets_for",
    "tokens_from",
    "scrollbars_from",
    "setup",
    "gpu_renderer_source",
    "fake",
    "defined_by",
    "provides",
    // `nsh_gpu::GpuRegistry`, `nsh_base`'s `RichExtensionRegistry`.
    "gpu_renderer",
    "rich_extension",
];

/// Splits `item`'s body ([`parts`]), or none when it registers no
/// component directly, or when the split could change what it does in a
/// way the parts would not compile with, or nsh's describe program, which
/// compares the set the parts make (`__set` first, then the components)
/// with the function's on the machine that builds the app, would not see:
/// its parameter is not a plain name, a statement declares an item other
/// than a `use` (the parts could not name it), rebinds the parameter, or
/// is a macro before a component's statement (it could declare what that
/// names) other than the standard library's or `log`'s by its crate; the
/// body leaves early or defines a macro ([`Check`]); or it names the
/// parameter in code a `cfg` keeps or drops per target (under a `#[cfg]`
/// or `#[cfg_attr]`, by `cfg!`), other than in a chain of the registry's
/// own methods on it, which registers the same in any order.
fn split_body(item: &ItemFn) -> Option<Split> {
    let Some(FnArg::Typed(arg)) = item.sig.inputs.first() else {
        return None;
    };
    let syn::Pat::Ident(pat) = &*arg.pat else {
        return None;
    };
    if pat.by_ref.is_some() || pat.mutability.is_some() || pat.subpat.is_some() {
        return None;
    }
    let param = pat.ident.clone();
    let mut check = Check::default();
    check.visit_block(&item.block);
    if check.unsplittable {
        return None;
    }
    let mut uses = Vec::new();
    let mut rest = Vec::new();
    let mut components = Vec::new();
    let mut macros = false;
    for stmt in &item.block.stmts {
        match stmt {
            syn::Stmt::Item(Item::Use(_)) => {
                uses.push(stmt.clone());
                continue;
            }
            syn::Stmt::Item(_) => return None,
            syn::Stmt::Local(local) if binds(&local.pat, &param) => return None,
            syn::Stmt::Macro(m) => macros |= !by_std_crate(&m.mac.path),
            _ => {}
        }
        let tokens = quote!(#stmt);
        if per_target(tokens.clone()) && mentions(tokens, &param) && !on_param(stmt, &param) {
            return None;
        }
        match chain(stmt, &param) {
            Some(_) if macros => return None,
            Some(links) => {
                for link in links {
                    match link {
                        Link::Component(ty, at) => components.push((ty, at)),
                        Link::Call(stmt) => rest.push(stmt),
                    }
                }
            }
            None => rest.push(stmt.clone()),
        }
    }
    if components.is_empty() {
        return None;
    }
    Some(Split {
        param,
        uses,
        rest,
        components,
    })
}

/// A call of a chain on the parameter ([`chain`]).
enum Link {
    /// `.register::<C>()`: a part of its own, and where `register` is.
    Component(syn::Type, Span),
    /// Any other, on the parameter: `registry.module::<M>();`, for `__set`.
    Call(syn::Stmt),
}

/// The calls of `stmt`, in order, when it is a chain of the registry's
/// own methods ([`CHAIN`]) on `param` that registers a component:
/// `param.register::<A>().module::<M>().register::<B>();`, without
/// attributes.
fn chain(stmt: &syn::Stmt, param: &syn::Ident) -> Option<Vec<Link>> {
    let syn::Stmt::Expr(expr, Some(semi)) = stmt else {
        return None;
    };
    let mut links = Vec::new();
    let mut expr = expr;
    loop {
        match expr {
            syn::Expr::MethodCall(call)
                if call.attrs.is_empty() && CHAIN.iter().any(|m| call.method == m) =>
            {
                if call.method == "register" {
                    let turbofish = call.turbofish.as_ref()?;
                    let mut args = turbofish.args.iter();
                    let (Some(syn::GenericArgument::Type(ty)), None) = (args.next(), args.next())
                    else {
                        return None;
                    };
                    if !call.args.is_empty() {
                        return None;
                    }
                    links.push(Link::Component(ty.clone(), call.method.span()));
                } else {
                    let mut call = call.clone();
                    call.receiver = Box::new(syn::parse_quote!(#param));
                    links.push(Link::Call(syn::Stmt::Expr(
                        syn::Expr::MethodCall(call),
                        Some(*semi),
                    )));
                }
                expr = &call.receiver;
            }
            syn::Expr::Path(path)
                if path.attrs.is_empty() && path.qself.is_none() && path.path.is_ident(param) =>
            {
                if !links.iter().any(|l| matches!(l, Link::Component(..))) {
                    return None;
                }
                links.reverse();
                return Some(links);
            }
            _ => return None,
        }
    }
}

/// Whether `path` names a macro of the standard library or `log` through
/// its crate (`log::info!`, `std::println!`), which expands to an
/// expression that declares nothing a later statement could name.
fn by_std_crate(path: &syn::Path) -> bool {
    path.segments.len() > 1
        && ["std", "core", "alloc", "log"]
            .iter()
            .any(|c| path.segments[0].ident == c)
}

/// Whether `stmt` is a chain of the registry's own methods ([`CHAIN`]) on
/// `param`, attributes and all, whose arguments do not name `param`.
fn on_param(stmt: &syn::Stmt, param: &syn::Ident) -> bool {
    let syn::Stmt::Expr(expr, Some(_)) = stmt else {
        return false;
    };
    let mut expr = expr;
    loop {
        match expr {
            syn::Expr::MethodCall(call)
                if CHAIN.iter().any(|m| call.method == m)
                    && !call.args.iter().any(|a| mentions(quote!(#a), param)) =>
            {
                expr = &call.receiver;
            }
            syn::Expr::Path(path) => return path.qself.is_none() && path.path.is_ident(param),
            _ => return false,
        }
    }
}

/// Whether pattern `pat` binds `name`.
fn binds(pat: &syn::Pat, name: &syn::Ident) -> bool {
    struct Binds<'a>(&'a syn::Ident, bool);
    impl<'ast> Visit<'ast> for Binds<'_> {
        fn visit_pat_ident(&mut self, pat: &'ast syn::PatIdent) {
            self.1 |= pat.ident == *self.0;
            visit::visit_pat_ident(self, pat);
        }
    }
    let mut binds = Binds(name, false);
    binds.visit_pat(pat);
    binds.1
}

/// Whether `tokens` name `ident` anywhere.
fn mentions(tokens: TokenStream2, ident: &syn::Ident) -> bool {
    tokens.into_iter().any(|t| match t {
        proc_macro2::TokenTree::Ident(i) => i == *ident,
        proc_macro2::TokenTree::Group(g) => mentions(g.stream(), ident),
        _ => false,
    })
}

/// Whether `tokens` have code a `cfg` keeps or drops per target: an
/// attribute `#[cfg(…)]` or `#[cfg_attr(…)]`, or `cfg!(…)`, anywhere.
fn per_target(tokens: TokenStream2) -> bool {
    use proc_macro2::TokenTree;
    let cfg = |t: Option<&TokenTree>| matches!(t, Some(TokenTree::Ident(i)) if i == "cfg" || i == "cfg_attr");
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    tokens.iter().enumerate().any(|(at, t)| match t {
        TokenTree::Group(g) => {
            let attr = g.delimiter() == proc_macro2::Delimiter::Bracket
                && matches!(at.checked_sub(1).map(|p| &tokens[p]), Some(TokenTree::Punct(p)) if p.as_char() == '#')
                && cfg(g.stream().into_iter().next().as_ref());
            attr || per_target(g.stream())
        }
        TokenTree::Punct(p) => p.as_char() == '!' && at > 0 && cfg(tokens.get(at - 1)),
        _ => false,
    })
}

/// Finds what in a body makes splitting it unsafe ([`split_body`]): a
/// `return` that leaves the body (one in a closure or an `async` block
/// leaves that), and a `macro_rules!`, which may stand for anything a
/// later call expands to, under any name. An item in a block is that
/// block's: what it does is its own.
#[derive(Default)]
struct Check {
    /// The closures and `async` blocks around what is visited.
    inner: usize,
    unsplittable: bool,
}

impl<'ast> Visit<'ast> for Check {
    fn visit_expr_return(&mut self, e: &'ast syn::ExprReturn) {
        self.unsplittable |= self.inner == 0;
        visit::visit_expr_return(self, e);
    }

    fn visit_expr_closure(&mut self, e: &'ast syn::ExprClosure) {
        self.inner += 1;
        visit::visit_expr_closure(self, e);
        self.inner -= 1;
    }

    fn visit_expr_async(&mut self, e: &'ast syn::ExprAsync) {
        self.inner += 1;
        visit::visit_expr_async(self, e);
        self.inner -= 1;
    }

    fn visit_item(&mut self, item: &'ast Item) {
        if let Item::Macro(m) = item {
            self.unsplittable |= m.mac.path.is_ident("macro_rules");
        }
    }
}

/// The name of the part of component `ty`: its type's last name, ASCII
/// (a gate in the web runtime is named after it), else `component`.
fn type_name(ty: &syn::Type) -> String {
    let name = match ty {
        syn::Type::Path(p) => p.path.segments.last().map(|s| s.ident.unraw().to_string()),
        _ => None,
    };
    name.filter(|n| n.is_ascii())
        .unwrap_or_else(|| "component".to_owned())
}

/// Whether `specifier` is one an import can name the set by: a bare
/// specifier (`gallery/native`, `@acme/ui/forms`), not a path or URL, and
/// not nsh's own (`nsh`, `nsh/...`).
fn check_specifier(specifier: &str) -> Result<(), String> {
    let wanted = "a bare import specifier such as \"my-app/native\" or \"@acme/ui\"";
    if specifier.is_empty() {
        return Err(format!("the specifier is empty: {wanted}"));
    }
    if specifier == "nsh" || specifier.starts_with("nsh/") {
        return Err(format!(
            "`{specifier}` is nsh's own: the app's set needs a specifier of its own ({wanted})"
        ));
    }
    if specifier.starts_with('.') {
        return Err(format!(
            "`{specifier}` is a relative path: it must be {wanted}"
        ));
    }
    let segments: Vec<_> = specifier.split('/').collect();
    let scoped = specifier.starts_with('@');
    if scoped && segments.len() < 2 {
        return Err(format!(
            "`{specifier}`: a scoped specifier names a package (`@scope/name`)"
        ));
    }
    for (i, segment) in segments.iter().enumerate() {
        let name = if i == 0 && scoped {
            &segment[1..]
        } else {
            segment
        };
        if name.is_empty() || name == "." || name == ".." {
            return Err(format!("`{specifier}` is not {wanted}"));
        }
        if let Some(c) = name
            .chars()
            .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~')))
        {
            return Err(format!("`{specifier}` has `{c}`: it must be {wanted}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use syn::parse_quote;

    use super::{check_specifier, split_body, type_name};

    /// The parts `item` is split into: its components' names, and whether
    /// it has `__set`; none when it is not split.
    fn split(item: syn::ItemFn) -> Option<(Vec<String>, bool)> {
        split_body(&item).map(|s| {
            (
                s.components.iter().map(|(ty, _)| type_name(ty)).collect(),
                !s.rest.is_empty(),
            )
        })
    }

    #[test]
    fn each_component_of_a_chain_on_the_parameter_is_a_part() {
        assert_eq!(
            split(parse_quote!(
                fn native(registry: &mut Registry) {
                    use crate::ui::*;
                    registry.register::<Button>().register::<ui::DatePicker>();
                    registry.register::<Badge>();
                }
            )),
            Some((
                vec!["Button".into(), "DatePicker".into(), "Badge".into()],
                false
            ))
        );
        // The chain's other calls are `__set`'s.
        let item: syn::ItemFn = parse_quote!(
            fn native(r: &mut Registry) {
                r.tokens_from(TOKENS)
                    .register::<Button>()
                    .module::<Labels>()
                    .register::<Chart>()
                    .gpu_renderer("scene", Scene::new);
                r.setup(|| ());
            }
        );
        let split = split_body(&item).unwrap();
        assert_eq!(split.components.len(), 2);
        let rest: Vec<syn::Stmt> = vec![
            parse_quote!(r.tokens_from(TOKENS);),
            parse_quote!(r.module::<Labels>();),
            parse_quote!(r.gpu_renderer("scene", Scene::new);),
            parse_quote!(r.setup(|| ());),
        ];
        assert_eq!(split.rest, rest);
    }

    /// A registration the macro does not see as one is `__set`'s.
    #[test]
    fn other_registrations_are_the_sets() {
        assert_eq!(
            split(parse_quote!(
                fn native(r: &mut Registry) {
                    r.register::<Button>();
                    #[cfg(feature = "maps")]
                    r.register::<Map>();
                    for f in ALL {
                        f(r);
                    }
                    other.register::<Badge>();
                    log::info!("registered");
                }
            )),
            Some((vec!["Button".into()], true))
        );
        assert_eq!(
            split(parse_quote!(
                fn native(registry: &mut Registry) {
                    registry.setup(|| ());
                }
            )),
            None
        );
    }

    /// A body whose split could change what it does in a way the parts
    /// would not compile with, or the describe program would not see, is
    /// not split.
    #[test]
    fn a_body_the_split_could_change_is_not_split() {
        let unsplit: Vec<syn::ItemFn> = vec![
            parse_quote!(
                fn native(r: &mut Registry) {
                    if SKIP {
                        return;
                    }
                    r.register::<A>();
                }
            ),
            parse_quote!(
                fn native(r: &mut Registry) {
                    let Some(x) = X else { return };
                    r.register::<A>();
                }
            ),
            parse_quote!(
                fn native(r: &mut Registry) {
                    let r = &mut *OTHER;
                    r.register::<A>();
                }
            ),
            parse_quote!(
                fn native(mut r: &mut Registry) {
                    r.register::<A>();
                }
            ),
            parse_quote!(
                fn native(r: &mut Registry) {
                    type Local = A;
                    r.register::<Local>();
                }
            ),
            // A macro statement before a component's, which could declare
            // what it names.
            parse_quote!(
                fn native(r: &mut Registry) {
                    my_macro!();
                    r.register::<A>();
                }
            ),
            parse_quote!(
                fn native(r: &mut Registry) {
                    info!("registering");
                    r.register::<A>();
                }
            ),
            // A macro a block defines.
            parse_quote!(
                fn native(r: &mut Registry) {
                    {
                        macro_rules! warn {
                            () => {
                                return
                            };
                        }
                        warn!();
                    }
                    r.register::<A>();
                }
            ),
            // The registry in code a `cfg` keeps on some targets only.
            parse_quote!(
                fn native(r: &mut Registry) {
                    r.register::<A>();
                    #[cfg(target_arch = "wasm32")]
                    helper(r);
                }
            ),
            parse_quote!(
                fn native(r: &mut Registry) {
                    r.register::<A>();
                    if cfg!(target_arch = "wasm32") {
                        helper(r);
                    }
                }
            ),
            parse_quote!(
                fn native(r: &mut Registry) {
                    r.register::<A>();
                    {
                        #[cfg_attr(feature = "web", allow(unused))]
                        let n = r.specs().len();
                    }
                }
            ),
            parse_quote!(
                fn native(r: &mut Registry) {
                    r.register::<A>();
                    #[cfg(feature = "web")]
                    my_macro!(r);
                }
            ),
            parse_quote!(
                fn native(r: &mut Registry) {
                    #[cfg(feature = "web")]
                    r.register::<A>().native_values(names(r));
                }
            ),
        ];
        for item in unsplit {
            assert!(split_body(&item).is_none(), "{}", quote::quote!(#item));
        }
        // The standard library's and `log`'s macros by their crate declare
        // nothing.
        assert_eq!(
            split(parse_quote!(
                fn native(r: &mut Registry) {
                    log::info!("registering");
                    std::println!("registering");
                    r.register::<A>();
                }
            )),
            Some((vec!["A".into()], true))
        );
        // What leaves a closure, an `async` block or a loop does not leave
        // the body. Reads of the set, helpers, macros after the components:
        // the describe program finds what they change.
        assert_eq!(
            split(parse_quote!(
                fn native(r: &mut Registry) {
                    r.setup(|| {
                        if SKIP {
                            return;
                        }
                        my_macro!();
                    });
                    for x in ALL {
                        if x {
                            break;
                        }
                    }
                    r.register::<A>();
                    helpers::register(r);
                    log::info!("{:?} {r:?}", r);
                    let n = r.specs().len();
                    Clone::clone_from(r, &other);
                    my_macro!(r);
                }
            )),
            Some((vec!["A".into()], true))
        );
        // A chain on the registry under a `cfg`, or a `cfg` that does not
        // name it, registers the same on any target; a variable named
        // `cfg` is no `cfg`.
        assert_eq!(
            split(parse_quote!(
                fn native(r: &mut Registry) {
                    #[cfg(feature = "maps")]
                    use maps::Map;
                    #[cfg(feature = "maps")]
                    r.register::<Map>().module::<Maps>();
                    if cfg!(debug_assertions) {
                        log::info!("debug");
                    }
                    r.register::<A>();
                    helper(r, cfg);
                }
            )),
            Some((vec!["A".into()], true))
        );
    }

    /// Each part has the function's lint attributes, an `expect` as an
    /// `allow`.
    #[test]
    fn the_parts_have_the_functions_lints() {
        let item: syn::ItemFn = parse_quote!(
            #[doc = "The set."]
            #[allow(deprecated)]
            #[expect(unused_mut, reason = "kept")]
            #[cfg_attr(test, deny(warnings), doc = "tested")]
            #[cfg_attr(test, inline)]
            #[inline]
            fn native(r: &mut Registry) {}
        );
        let lints: Vec<String> = super::lint_attrs(&item.attrs)
            .iter()
            .map(|a| quote::quote!(#a).to_string())
            .collect();
        assert_eq!(
            lints,
            [
                "# [allow (deprecated)]",
                "# [allow (unused_mut , reason = \"kept\")]",
                "# [cfg_attr (test , deny (warnings))]",
            ]
        );
    }

    #[test]
    fn specifiers_are_bare_and_not_nshs() {
        for ok in [
            "gallery/native",
            "app",
            "@acme/ui",
            "@acme/ui/forms",
            "my-app_2/v1.0",
        ] {
            assert_eq!(check_specifier(ok), Ok(()), "{ok}");
        }
        for bad in [
            "",
            "nsh",
            "nsh/base",
            "nsh/base/mobile",
            "./native",
            "../native",
            "/native",
            "app/",
            "app//native",
            "app/../x",
            "@acme",
            "@/ui",
            "https://x.io/a",
            "app native",
            "app\\native",
            ".hidden",
        ] {
            assert!(check_specifier(bad).is_err(), "{bad:?}");
        }
    }
}
