//! Headless tests of nsh apps.
//!
//! The driver ([`Headless`], the module `headless`) runs an app on an
//! engine without a window, with display frames at 60 Hz, applies its mount
//! batches to a model of the native views ([`Screen`]) and takes the steps a
//! user would on what they show: press, type, submit, scroll, wait. It needs
//! no QuickJS: a Rust app's tests run its root with this crate's default
//! features.
//!
//! ```ignore
//! let mut app =
//!     nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<my_app::App>()))
//!         .unwrap();
//! app.wait_for("Count: 0")?;
//! app.press("Tap")?;
//! app.wait_for("Count: 1")?;
//! ```
//!
//! Feature `js` is `nsh test`'s side: the `nsh/test` module ([`registry`])
//! test files import, each test file on an engine of its own
//! ([`run_file`]), and the headless runner of an app with Rust crates
//! ([`runner`]). Feature `bundle` builds entries in this process: a TSX
//! entry against the UI sets its hosts serve, as `nsh run` builds it
//! ([`compile_tsx`], [`tsx`]), and `nsh test`'s [`compiler`].
//!
//! ```ignore
//! let sets = vec![nsh_base::registry(), my_app_native::registry()];
//! let mut app = nsh_testing::tsx("../App.tsx", sets).unwrap();
//! app.wait_for("Ready")?;
//! ```

#[cfg(feature = "agent")]
pub mod agent;
mod drag;
#[cfg(feature = "js")]
mod driver;
mod duration;
mod failure;
// An engine on a thread of its own: not in WebAssembly, where only the
// agent's model runs (the web's page).
#[cfg(not(target_arch = "wasm32"))]
mod headless;
pub mod menu;
#[cfg(feature = "js")]
mod module;
#[cfg(feature = "js")]
mod page_host;
#[cfg(any(feature = "agent", feature = "js"))]
mod pick_protocol;
pub mod root;
#[cfg(feature = "js")]
mod run;
#[cfg(feature = "js")]
mod runner;
mod screen;
mod selector;
mod storage;
#[cfg(any(feature = "agent", feature = "js"))]
mod style_protocol;
mod touch;
mod trace;
#[cfg(feature = "js")]
mod values;
#[cfg(any(feature = "agent", feature = "js"))]
mod window_json;

#[cfg(feature = "bundle")]
use std::{path::Path, sync::Arc};

#[cfg(feature = "js")]
use nsh_core::element::Registry;
#[cfg(feature = "bundle")]
use nsh_core::element::description::SetDescription;
#[cfg(feature = "bundle")]
use nsh_engine::{Bundle, EngineConfig};

#[cfg(all(feature = "live", not(target_arch = "wasm32")))]
pub use self::headless::UreqNetwork;
#[cfg(not(target_arch = "wasm32"))]
pub use self::headless::{
    AudioCall, Browser, DialogAnswer, DirectoryAssets, Headless, HistoryEntry, RecordingNetwork,
    StubHandler, StubNetwork, StubReply, StubResponse, StubRoute, WAIT, default_answer,
    print_batch, start,
};
pub use self::{
    drag::DragOptions,
    failure::{SCREEN_TEXT_LIMIT, screen_texts},
    root::{RootProps, WindowedRoot, WindowedRootWith, windowed_root, windowed_root_with},
    screen::{LayoutNode, LayoutScroll, LayoutText, Pick, Screen},
    storage::MemoryStorage,
    touch::{TouchAction, TouchPointer},
};
#[cfg(feature = "js")]
pub use self::{
    driver::Host,
    module::{
        App, ClockOptions, ColorScheme, Entries, Expectation, NetworkOption, OpenOptions, Platform,
        ResolvedBoxShadow, RouteOption, SPECIFIER, SafeArea, SpanStyle, StubRequest, Testing,
        ViewStyle, registry,
    },
    run::{
        BailCounter, Built, Compile, Entry, Failure, FailureLocation, HostOptions, HostTarget,
        Output, StartHost, TestFilter, TestResult, TestRun, TestStatus, extract_location, run_file,
    },
    runner::{PROTOCOL, Reply, RunnerMessage, TestRequest, runner},
};

/// The sets the entry `nsh test` makes for a test file is built against
/// besides the app's: `nsh/test` ([`registry`]) and the module that runs
/// the file's tests.
#[cfg(feature = "js")]
pub fn test_sets() -> Vec<Registry> {
    vec![registry(), module::runner_registry()]
}

/// The TSX (or TS, JS) entry `entry` bundled with nsh's bundler and
/// compiled to QuickJS bytecode against `ui_sets`, as `nsh run` builds it:
/// the app to run (`EngineConfig::new(bundle)`), or what failed. Build it
/// once for several tests and clone it.
#[cfg(feature = "bundle")]
pub fn compile_tsx(entry: impl AsRef<Path>, ui_sets: &[Registry]) -> Result<Bundle, String> {
    let (app, map, _) = build(entry.as_ref(), ui_sets, None)?;
    Ok(match map {
        Some(map) => app.with_source_map(map),
        None => app,
    })
}

/// `entry` built against `ui_sets`: its bytecode, its source map and the
/// directory its assets are named from (`nsh_bundler::Bundle::asset_root`:
/// the app's of `asset_root_from` when given, else the entry's).
#[cfg(feature = "bundle")]
fn build(
    entry: &Path,
    ui_sets: &[Registry],
    asset_root_from: Option<std::path::PathBuf>,
) -> Result<(Bundle, Option<String>, std::path::PathBuf), String> {
    let sets: Vec<SetDescription> = ui_sets
        .iter()
        .flat_map(Registry::sets)
        .map(SetDescription::from)
        .collect();
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: entry.to_path_buf(),
        minify: false,
        split: false,
        ui_sets: sets.clone(),
        development: true,
        asset_root_from,
        ..Default::default()
    })
    .map_err(|e| format!("{}: {e}", entry.display()))?;
    let bytecode = nsh_js::compile_bytecode_with(&bundle.code, false, &sets)
        .map_err(|e| format!("{}: {e}", entry.display()))?;
    // Under what its nsh.json declares, as on a device.
    let capabilities = bundle.capabilities.map(|c| c.to_json().to_string());
    // SAFETY: compiled by this runtime just now, from the app's sources.
    let app = unsafe { Bundle::bytecode(bytecode) }
        .with_capabilities_json(capabilities.as_deref())
        .map_err(|e| format!("{}: {e}", entry.display()))?
        // The links it claims and its main window's launch options, as a
        // packaged app's runner reads them.
        .with_links(bundle.links)
        .with_main_window(bundle.main_window.as_deref())
        .with_application(bundle.application.as_deref());
    Ok((app, bundle.source_map, bundle.asset_root))
}

/// Builds the entries of `nsh test` ([`TestRun::compile`]) in this
/// process, against `ui_sets` (and [`test_sets`] for test files).
#[cfg(feature = "bundle")]
pub fn compiler(ui_sets: Vec<Registry>) -> Compile {
    Arc::new(move |entry: &Path, kind: Entry| {
        // An app's directory: the entry its `nsh.json` names, else its
        // `App.tsx`.
        let entry = &if entry.is_dir() {
            nsh_bundler::app_dir::config_entry(entry)
                .ok()
                .flatten()
                .unwrap_or_else(|| entry.join(nsh_bundler::app_dir::ENTRY))
        } else {
            entry.to_owned()
        };
        let (bundle, source_map, asset_root) = match kind {
            Entry::App => build(entry, &ui_sets, None)?,
            Entry::TestFile => {
                let mut sets = ui_sets.clone();
                sets.extend(test_sets());
                // The entry is in the run's work directory, which may be
                // outside the app: what the test file imports is named
                // from the test file's app.
                build(entry, &sets, run::test_file_of(entry))?
            }
        };
        Ok(Built::Js {
            bundle: Box::new(bundle),
            source_map,
            asset_root,
        })
    })
}

/// Starts the TSX entry `entry` built against `ui_sets` ([`compile_tsx`])
/// on a phone-sized headless engine ([`EngineConfig::new`]) serving them.
#[cfg(feature = "bundle")]
pub fn tsx(entry: impl AsRef<Path>, ui_sets: Vec<Registry>) -> Result<Headless, String> {
    let app = compile_tsx(entry, &ui_sets)?;
    Headless::start(EngineConfig {
        ui_sets,
        ..EngineConfig::new(app)
    })
    .map_err(|e| format!("the engine did not start: {e}"))
}
