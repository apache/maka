//! JS bundler for nsh apps, written in Rust end to end (no Node.js).
//!
//! Each `.tsx`/`.jsx` module is compiled by nsh's JSX compiler ([`jsx`],
//! TypeScript removed in the same pass) against the native modules (`nsh`,
//! `nsh:rt`, ...), which stay imports; rolldown bundles the app into one
//! ES module holding only the app's code. The runtime is native, so apps
//! need no `node_modules` for it.

pub mod app_dir;
#[cfg(feature = "bundle")]
mod bundle;
#[cfg(feature = "bundle")]
mod classes;
mod compile;
#[cfg(feature = "bundle")]
mod coverage;
#[cfg(feature = "bundle")]
pub mod deps;
mod hot;
#[cfg(feature = "bundle")]
mod image;
mod jsx;
#[cfg(feature = "bundle")]
mod link;
#[cfg(feature = "bundle")]
mod minify;
#[cfg(feature = "bundle")]
mod natives;
pub mod nshm;
#[cfg(feature = "bundle")]
mod plugin;
mod props;
#[cfg(feature = "bundle")]
mod shaders;
#[cfg(feature = "bundle")]
mod split;
#[cfg(feature = "bundle")]
mod types;

#[cfg(feature = "bundle")]
pub use bundle::*;
#[cfg(feature = "bundle")]
pub use classes::{UnknownClassAt, unknown_class_warnings, unknown_classes};
#[cfg(feature = "bundle")]
pub use link::rewrite_imports;
#[cfg(feature = "bundle")]
pub use minify::minify_module;
#[cfg(feature = "bundle")]
pub use natives::{Imported, NativeUse};
#[cfg(feature = "bundle")]
#[doc(hidden)]
pub mod internal {
    //! Source diagnostics shared with nsh-cli only.
    pub use crate::{
        classes::{JsxDiagnostics, check_jsx},
        shaders::InvalidShaderAt,
    };
}
#[cfg(feature = "bundle")]
pub use types::{
    TSCONFIG, TSCONFIG_BASE, tokens_declaration, translation_warnings, translations_declaration,
    type_definitions,
};

/// Compiles one module (TSX, JSX, TS or JS, as `name`'s extension says) to
/// the ES module the runtime runs: TypeScript removed, JSX compiled, imports
/// kept (only nsh's native modules resolve at run time, so a single module
/// importing nothing else is a whole app). For hosts that cannot bundle,
/// such as the website's playground in WebAssembly; errors come back as
/// text with a code frame.
pub fn compile_module(
    name: &str,
    source: &str,
    ui_sets: &[nsh_core::element::description::SetDescription],
) -> Result<String, String> {
    let path = std::path::Path::new(name);
    let source_type = oxc::span::SourceType::from_path(path).map_err(|e| e.to_string())?;
    let modules = compile::NativeModules::new(ui_sets);
    let compiled = compile::compile_native(
        path,
        source_type,
        source,
        None,
        compile::Instrumentation::Build { hot_key: None },
        Some(name),
        &modules,
        None,
    )
    .map_err(|e| compile::strip_ansi(&e))?;
    for d in &compiled.destructured {
        log::warn!(target: "nsh::build", "{name}:{}:{}: {}", d.line, d.column, d.message());
    }
    Ok(compiled.code)
}

#[cfg(test)]
mod tests {
    #[test]
    fn compile_module_makes_a_runnable_module() {
        let code = super::compile_module(
            "App.tsx",
            "import { mount, signal, View } from \"nsh\";\n\
             import { Button } from \"nsh/base\";\n\
             const n: number = 1;\n\
             function App() { const c = signal(n); return <Button><View onPress={() => c.set(2)} /></Button>; }\n\
             mount(App);\n",
            &[nsh_base::registry().into()],
        )
        .unwrap();
        assert!(code.contains("from \"nsh:rt\""), "{code}");
        assert!(code.contains("from \"nsh/base\""), "{code}");
        assert!(!code.contains(": number"), "types are removed: {code}");
        assert!(!code.contains("<View"), "JSX is compiled: {code}");
    }

    #[test]
    fn compile_module_compiles_enums() {
        let code = super::compile_module(
            "App.ts",
            "enum Side { Buy, Sell = 4 }\n\
             const enum Trend { Up = 1, Down }\n\
             export const values = [Side.Sell, Side[0], Trend.Down];\n",
            &[],
        )
        .unwrap();
        assert!(!code.contains("enum "), "enums are compiled: {code}");
        // Each member gets its value and its reverse mapping (`Side[0]`):
        // the first is 0, an explicit value is kept, and the next one counts
        // on from the member before it.
        assert!(code.contains(r#"Side[Side["Buy"] = 0] = "Buy""#), "{code}");
        assert!(
            code.contains(r#"Side[Side["Sell"] = 4] = "Sell""#),
            "{code}"
        );
        // A `const enum` is compiled as an object too (oxc does not inline its
        // members here), with `Down` counted on from `Up = 1`.
        assert!(
            code.contains(r#"Trend[Trend["Down"] = 2] = "Down""#),
            "{code}"
        );
    }

    #[test]
    fn compile_module_errors_have_a_code_frame_without_colors() {
        let err = super::compile_module("App.tsx", "const = ;", &[]).unwrap_err();
        assert!(err.contains("const = ;"), "{err}");
        assert!(!err.contains('\u{1b}'), "{err}");
    }
}

#[cfg(all(test, feature = "bundle"))]
mod standard_tests;
