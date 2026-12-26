//! QuickJS host for nsh.
//!
//! [`Host`] owns one QuickJS runtime and context, installs the globals
//! apps use (`console`, timers, web APIs such as `fetch`), serves nsh's
//! native modules (`nsh`, `nsh:rt`, `nsh/*`: the reactive graph, the
//! renderer, components), queues what the app changes as
//! [`nsh_core::Op`]s and dispatches native events back into JS.
//!
//! A host is single-threaded (`!Send`): create and use it on the engine
//! thread.

/// The optional standard modules this build has, by the name of the
/// runtime's Cargo feature that adds each (`zlib`, `crypto`): importing one
/// it does not have fails. A host reports them with the parts its UI sets
/// provide.
#[doc(hidden)]
pub const STANDARD_PARTS: &[&str] = &[
    #[cfg(feature = "zlib")]
    "zlib",
    #[cfg(feature = "crypto")]
    "crypto",
];

mod animated;
mod bytecode;
mod canvas;
mod chunks;
mod classes;
mod clock;
mod components;
mod console;
mod coverage;
mod declarations;
mod desktop;
mod dom;
mod env;
mod error;
mod extensions;
mod host;
mod host_channel;
mod hot;
mod i18n;
mod input_action;
mod keymap;
mod list;
mod modules;
mod navigation;
mod net;
mod platform_modules;
mod protocol;
mod reactive;
mod rejections;
mod resource;
mod sandbox;
mod space_bridge;
mod standard;
mod state;
/// Engine-internal runtime extension plumbing (`nsh-js` <-> `nsh-engine`).
#[doc(hidden)]
pub mod runtime_extensions {
    pub use crate::extensions::{Event, MAX_PACKAGE_BYTES, Source};
}
#[doc(hidden)]
pub mod surface;
mod timers;
mod touch;
mod web;
#[cfg(test)]
mod web_evaluation;
mod web_page;
mod window;

// The typed API check (docs/dev/geometry.md, "Typed API"): the scan is
// nsh-core's; this crate's lists are `unitless.txt` and `untyped.txt`.
#[cfg(test)]
#[path = "../../nsh-core/src/geometry/unit_scan.rs"]
mod unit_scan;

#[cfg(test)]
#[test]
fn public_api_is_typed() {
    unit_scan::check(std::path::Path::new(env!("CARGO_MANIFEST_DIR")), &[]);
}

pub use nsh_core::{
    js::Limits,
    platform::{ColorScheme, Environment, Idiom, Os},
};

pub use crate::{
    bytecode::{
        BUNDLE_NAME, BYTECODE_VERSION, Strip, compile_bytecode, compile_bytecode_with,
        compile_chunk_bytecode, compile_extension_bytecode, compile_sandbox_bytecode,
        compile_sandbox_bytecode_with_stop,
    },
    coverage::{COVERAGE_GLOBAL, CoveragePoint, CoverageSink, CoverageSnapshot, CoveredModule},
    declarations::type_definitions,
    env::Release,
    error::JsError,
    host::{
        ErrorHandler, ExtensionFailureHandler, Host, HostOptions, LineExtentMeasurer, TextMeasurer,
    },
    net::{FetchEvent, FetchOp, HttpBody, HttpHead, HttpRequest, NetworkQueue, RequestId},
};

/// Marks an engine context to mount plain JS roots on the host's surface
/// instead of opening an implicit desktop window. Explicit windows and
/// the platform environment are unchanged.
#[doc(hidden)]
#[must_use]
pub fn with_inline_root(
    context: nsh_core::element::EngineContext,
) -> nsh_core::element::EngineContext {
    context.with(dom::InlineRoot)
}

/// The names native module `specifier` exports, if it is one: nsh's own
/// modules, the runtime's and those of `ui_sets` (a bundler checks named
/// imports against them).
pub fn native_module_exports(
    specifier: &str,
    ui_sets: &[nsh_core::element::description::SetDescription],
) -> Option<Vec<String>> {
    modules::ModuleTable::compiling(ui_sets).export_names(specifier)
}
