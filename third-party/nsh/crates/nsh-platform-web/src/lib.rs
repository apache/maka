//! WebAssembly backend for nsh: runs an app in a browser page and renders
//! it to the DOM: apps published with `nsh package --target web`, the web
//! development host and the website's live demos. `platform.os` is `"web"`;
//! the page reports the idiom (phone, tablet or desktop browser), locale
//! and the user's settings ([`nsh_environment`]).
//!
//! - The app's TSX runs on the browser's own JavaScript engine (feature
//!   `browser`): the page imports its ES modules, which reach the Rust
//!   engine, reactive graph and components through `src/browser/`. The
//!   module has no JS interpreter of its own.
//! - The engine runs on the page's main thread ([`nsh_engine::LocalEngine`]):
//!   the JS runtime (`web/nsh.js`) calls [`nsh_pump`] after input and when
//!   the deadline it returned is reached.
//! - Each commit becomes one JSON batch ([`encode`]) applied by the DOM
//!   mounter: absolutely positioned elements at the frames the core laid
//!   out, CSS made here from the view styles.
//! - Text is laid out here with the browser's font measurements and drawn
//!   run by run ([`text`]); native animations run here on
//!   `requestAnimationFrame` ([`animation`]).
//!
//! - `fetch` runs on the browser's `fetch` ([`net`]).
//! - What the module leaves out, the syntaxes code is highlighted with,
//!   comes from the page the first time it is needed ([`nsh_data`],
//!   `nsh_core::runtime_data`).
//!
//! There are no native components; web views are `<iframe>`s and scroll
//! views use the browser's scrolling. Off WebAssembly this crate is empty.

#![cfg(target_arch = "wasm32")]

#[cfg(feature = "browser-core")]
mod browser;

mod animation;
mod app_sets;
mod canvas;
mod encode;
mod event;
mod ffi;
#[cfg(feature = "browser-core")]
mod filesystem;
mod gpu;
mod net;
mod shader;
mod storage;
#[cfg(test)]
mod test_log;
mod text;
mod websocket;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use nsh_core::{
    Command, EventKind, EventPayload, MountBatch, MountItem, PayloadValue, Points, ROOT_ID, Size,
    canvas::render::RenderFailure,
    geometry::{DevicePixels, point, px, size},
    keymap::{Key, KeyMatch, Keymap, Keystroke, Modifiers},
    notifications::NotificationCommand,
};
use nsh_engine::{
    App, Assets, ColorScheme, EngineConfig, EngineControl, Environment, Idiom, Lifecycle, Limits,
    LocalEngine, MountSink, Os,
};

use crate::{animation::UiAnimation, encode::Out, event::key_modifiers, text::WebTextEngine};
pub use crate::{
    net::{nsh_fetch_body_wanted, nsh_fetch_data, nsh_fetch_end, nsh_fetch_failed, nsh_fetch_head},
    storage::{nsh_storage_changed, nsh_storage_reply},
    websocket::{nsh_websocket_event, nsh_websocket_reply},
};

#[cfg(feature = "browser-core")]
type FsRegistryFn = fn() -> Registry;
#[cfg(feature = "browser-core")]
type FsFactoryFn = fn(String) -> std::sync::Arc<dyn nsh_core::filesystem::FileSystem>;
#[cfg(feature = "browser-core")]
type FsReplyFn = fn(u32, &str, &[u8]) -> f64;

type PluginBinaryOutbox = (
    u32,
    std::collections::VecDeque<u32>,
    rustc_hash::FxHashMap<u32, Vec<u8>>,
);

thread_local! {
    static APP: RefCell<Option<Running>> = const { RefCell::new(None) };
    /// Batches submitted during a pump, applied after it (the sink cannot
    /// reach the running app while it pumps).
    static BATCHES: RefCell<Vec<MountBatch>> = const { RefCell::new(Vec::new()) };
    /// Encoded DOM batches produced before `pump()` (animation ticks, shaders)
    /// held until `flush()` so text measurements during `pump()` never force
    /// a layout of freshly mutated DOM.
    static PENDING_SUBMITS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// The bytes of the asset JS hands over in `read_asset`.
    pub(crate) static ASSET: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
    static FRAME_REQUESTED: Cell<bool> = const { Cell::new(false) };
    /// A test session's model of the app (`nsh test --target web`,
    /// [`nsh_test_start`]): every batch and error goes to it.
    #[cfg(feature = "dev")]
    static TEST_MODEL: RefCell<Option<std::sync::Arc<nsh_testing::agent::Model>>> =
        const { RefCell::new(None) };
    /// The last answer of [`nsh_test_answer`] (JSON).
    #[cfg(feature = "dev")]
    static TEST_ANSWER: RefCell<String> = const { RefCell::new(String::new()) };
    /// The page's URL, which relative request URLs resolve against.
    static BASE_URL: RefCell<Option<String>> = const { RefCell::new(None) };
    /// The launch parameters of the next app the page starts
    /// ([`nsh_set_host_params`]): its `host.params`.
    static HOST_PARAMS: RefCell<serde_json::Map<String, serde_json::Value>> = RefCell::new(serde_json::Map::new());
    /// The address the next app starts at ([`nsh_set_page_url`]).
    static PAGE_URL: RefCell<Option<String>> = const { RefCell::new(None) };
    /// What the page reported last ([`nsh_environment`]), kept for the
    /// next start ([`nsh_start_rust`], `nsh_browser_start`).
    static PAGE: Cell<Option<Environment>> = const { Cell::new(None) };
    /// The app's keyboard shortcuts (`MountItem::Keymap`), matched in
    /// [`nsh_key`] while a key event is being handled. Apart from [`APP`]
    /// so that matching never needs the engine.
    static KEYMAP: RefCell<Option<std::sync::Arc<Keymap>>> = const { RefCell::new(None) };
    /// The UI sets apps import ([`set_ui_sets`]; by default `nsh/base`).
    static UI_SETS: RefCell<Option<Vec<nsh_core::element::Registry>>> = const { RefCell::new(None) };
    /// The app's own UI sets their gates added ([`add_ui_set`], [`ui_set!`],
    /// [`add_ui_set_part`], [`ui_set_part!`]), served after `nsh/base`'s
    /// parts.
    static APP_SETS: RefCell<app_sets::AppSets> = const { RefCell::new(app_sets::AppSets::new()) };
    /// A Rust app's components whose part of its own UI set the page
    /// loads on demand, with the part's gate ([`ui_set_parts_on_demand`]).
    #[cfg(feature = "app-parts")]
    static APP_PARTS: Cell<&'static [(&'static str, &'static str)]> = const { Cell::new(&[]) };
    /// What makes the Rust app's root ([`set_root`]), for [`nsh_start_rust`].
    static ROOT: RefCell<Option<Box<dyn Fn() -> nsh_core::element::Root>>> = const { RefCell::new(None) };
    /// What the last [`nsh_compile`] made: the module or the error.
    #[cfg(feature = "compiler")]
    static COMPILED: RefCell<String> = const { RefCell::new(String::new()) };
    /// `fs/promises`'s registry builder, installed by [`nsh_std_fs`].
    #[cfg(feature = "browser-core")]
    static FS_REGISTRY: Cell<Option<FsRegistryFn>> = const { Cell::new(None) };
    /// Browser OPFS filesystem constructor, installed by [`nsh_std_fs`].
    #[cfg(feature = "browser-core")]
    static FS_FACTORY: Cell<Option<FsFactoryFn>> = const { Cell::new(None) };
    /// OPFS reply handler, installed by [`nsh_std_fs`].
    #[cfg(feature = "browser-core")]
    static FS_REPLY: Cell<Option<FsReplyFn>> = const { Cell::new(None) };
    /// The running app's persistent browser filesystem namespace (for lazy [`nsh_std_fs`]).
    #[cfg(feature = "browser-core")]
    static FS_NAMESPACE: RefCell<Option<String>> = const { RefCell::new(None) };
    /// Queued `Command::PluginBinary` frames waiting for `nsh.js` to copy them out.
    static PLUGIN_BINARY_OUTBOX: RefCell<PluginBinaryOutbox> = RefCell::new((
        0,
        std::collections::VecDeque::new(),
        rustc_hash::FxHashMap::default(),
    ));
}

const MAX_PLUGIN_BINARY_OUTBOX: usize = 256;

pub(crate) fn store_plugin_binary(bytes: Vec<u8>) -> u32 {
    PLUGIN_BINARY_OUTBOX.with(|o| {
        let mut outbox = o.borrow_mut();
        while outbox.2.len() >= MAX_PLUGIN_BINARY_OUTBOX {
            if let Some(oldest) = outbox.1.pop_front() {
                outbox.2.remove(&oldest);
            } else {
                outbox.2.clear();
                break;
            }
        }
        outbox.0 = outbox.0.wrapping_add(1).max(1);
        let handle = outbox.0;
        outbox.1.push_back(handle);
        outbox.2.insert(handle, bytes);
        handle
    })
}

/// What [`ui_sets!`] gives.
pub use nsh_core::element::Registry;

/// Sets the UI sets the apps started from now on serve: `nsh/base` and
/// an app's own Rust components (`nsh.json` `"rust"`). A runtime built for
/// the app ([`ui_sets!`]) passes them before the page starts anything.
pub fn set_ui_sets(sets: Vec<Registry>) {
    UI_SETS.with(|s| *s.borrow_mut() = Some(sets));
}

/// Adds one of the app's own UI sets to the apps started from now on,
/// after `nsh/base`'s parts ([`ui_set!`]'s gate calls it). A set added
/// again replaces nothing: the first stays.
pub fn add_ui_set(set: Registry) {
    APP_SETS.with(|s| s.borrow_mut().add(set));
}

/// Adds part `part` of the app's UI set imported as `specifier` (one
/// registered in parts, `#[native_module]`), the set's
/// `index`th, to the apps started from now on ([`ui_set_part!`]'s gate
/// calls it): `register` registers it into the set of that specifier.
/// Before the app starts, parts register in `index`
/// order, whichever order their gates run in; a part added after joins the
/// running set last, whatever its `index`. A part added again adds
/// nothing.
///
/// Only the code `nsh` generates calls it; it may change.
#[doc(hidden)]
pub fn add_ui_set_part(
    specifier: &'static str,
    part: &'static str,
    index: u32,
    register: fn(&mut Registry),
) {
    APP_SETS.with(|s| {
        s.borrow_mut().add_part(specifier, part, index, register);
    });
}

/// Says which of an app's components (feature `app-parts`) are registered
/// by a part of its own UI sets the page loads on demand:
/// `(component, gate)`, the gate a [`ui_set_part!`] exports. An element of
/// one made by name (`ComponentElement::by_name`) loads its part the first
/// time it is made, as one of `nsh/base`'s does in a Rust app (`nsh.json`
/// `"root"`). A TSX app's runtime calls it from its gate
/// `nsh_feature_app_parts`, which also installs the requester: its
/// `nsh/base` parts follow the app's imports, so only the app's own parts
/// load this way ([`request_tsx_part`]).
///
/// Only the code `nsh` generates calls it; it may change.
#[doc(hidden)]
#[cfg(feature = "app-parts")]
pub fn ui_set_parts_on_demand(parts: &'static [(&'static str, &'static str)]) {
    APP_PARTS.with(|p| p.set(parts));
    #[cfg(not(feature = "rust-parts"))]
    nsh_core::set_part_requester(request_tsx_part);
}

/// Asks the page for the parts of a TSX app's own UI sets that register
/// component `name`, made by name and not registered yet
/// ([`ui_set_parts_on_demand`]); warns, once per name, when none does, as
/// the core does without a requester.
#[cfg(all(feature = "app-parts", not(feature = "rust-parts")))]
fn request_tsx_part(name: &str) {
    thread_local! {
        static WARNED: RefCell<std::collections::BTreeSet<String>> = const { RefCell::new(std::collections::BTreeSet::new()) };
    }
    if !request_app_parts(name) && WARNED.with(|w| w.borrow_mut().insert(name.to_owned())) {
        log::warn!(
            "no UI set the app links registers `{name}`, which Rust code makes by name: it shows nothing until one does"
        );
    }
}

/// Asks the page for each part of the app's own UI sets that registers
/// component `name` ([`ui_set_parts_on_demand`]): whether one does.
#[cfg(feature = "app-parts")]
fn request_app_parts(name: &str) -> bool {
    let mut any = false;
    for data in app_part_data(APP_PARTS.with(Cell::get), name) {
        ffi::load_data(&data);
        any = true;
    }
    any
}

/// The runtime data (`ui_set:<set>__<part>`, [`ffi::load_data`]) of each
/// of `parts` that registers component `name`: every one, as two of the
/// app's sets may each have a component of that name.
#[cfg(any(feature = "app-parts", test))]
fn app_part_data<'a>(
    parts: &'a [(&str, &'a str)],
    name: &'a str,
) -> impl Iterator<Item = String> + 'a {
    parts
        .iter()
        .filter(move |(component, _)| *component == name)
        .map(|(_, gate)| {
            format!(
                "ui_set:{}",
                gate.strip_prefix("nsh_ui_set_").unwrap_or(gate)
            )
        })
}

/// The UI sets engines serve: [`set_ui_sets`]'s, else `nsh/base`'s parts
/// and the app's sets their gates added ([`add_ui_set`]). A Rust app's
/// runtime (feature `rust-parts`) has no `nsh/base` default: `rust_app!`
/// sets its sets before the page can start it, and a default would keep
/// parts of `nsh/base` the app never uses in its module.
fn ui_sets() -> Vec<Registry> {
    #[allow(unused_mut)]
    let mut sets = UI_SETS
        .with(|s| s.borrow().clone())
        .map(with_gated_parts)
        .unwrap_or_else(|| {
            #[cfg(feature = "rust-parts")]
            let mut sets = Vec::new();
            #[cfg(not(feature = "rust-parts"))]
            let mut sets = vec![base_set()];
            APP_SETS.with(|a| sets.extend(a.borrow_mut().sets()));
            sets
        });
    #[cfg(feature = "browser-core")]
    {
        if let Some(fs) = fs_registry() {
            sets.push(fs);
        }
        if let Some(audio) = audio_registry() {
            sets.push(audio);
        }
        if let Some(media_session) = media_session_registry() {
            sets.push(media_session);
        }
    }
    sets
}

/// The `fs/promises` runtime module registry when [`nsh_std_fs`] has run.
#[cfg(feature = "browser-core")]
pub(crate) fn fs_registry() -> Option<Registry> {
    FS_REGISTRY.with(Cell::get).map(|build| build())
}

/// Opens the browser OPFS filesystem for `namespace` when [`nsh_std_fs`] has run.
#[cfg(feature = "browser-core")]
fn open_filesystem(
    namespace: &str,
) -> Option<std::sync::Arc<dyn nsh_core::filesystem::FileSystem>> {
    FS_FACTORY
        .with(Cell::get)
        .map(|open| open(namespace.to_owned()))
}

#[cfg(feature = "browser-core")]
fn open_current_filesystem() -> Option<std::sync::Arc<dyn nsh_core::filesystem::FileSystem>> {
    FS_NAMESPACE.with(|n| n.borrow().as_deref().and_then(open_filesystem))
}

/// A Rust app's sets with the parts of `nsh/base`, and of its own sets
/// when it loads some on demand (feature `rust-app-parts`), whose gates
/// ran since (feature `rust-parts`): those of its main module, which ran
/// before it started, and the side modules of the components it makes by
/// name (`ComponentElement::by_name`).
fn with_gated_parts(sets: Vec<Registry>) -> Vec<Registry> {
    #[cfg(feature = "rust-parts")]
    {
        let mut sets = sets;
        #[cfg(feature = "app-parts")]
        APP_SETS.with(|a| sets.extend(a.borrow_mut().sets()));
        for part in nsh_base::gated_parts() {
            let mut set = Registry::ui_set(nsh_base::SPECIFIER);
            part(&mut set);
            sets.push(set);
        }
        sets
    }
    #[cfg(not(feature = "rust-parts"))]
    sets
}

/// Asks the page for the part of `nsh/base` that registers component
/// `name`, made by name and not registered yet: it loads the part's side
/// module and runs its gate, then [`nsh_after_gate`].
///
/// Each part of the app's own UI sets that registers a component of that
/// name ([`ui_set_parts_on_demand`], feature `rust-app-parts`) loads the
/// same way, by its gate. A name several register loads them all: the
/// request names no type, and the one whose type the element has makes it.
#[cfg(feature = "rust-parts")]
fn request_part(name: &str) {
    #[cfg(feature = "app-parts")]
    let app = request_app_parts(name);
    match nsh_base::parts::web_control_part(name).or_else(|| nsh_base::part_of_component(name)) {
        Some(part) => ffi::load_data(&format!("part:{part}")),
        #[cfg(feature = "app-parts")]
        None if app => {}
        #[cfg(feature = "app-parts")]
        None => log::warn!(
            "`{name}` is made by name, and neither nsh/base nor a part of the app's UI sets registers it"
        ),
        #[cfg(not(feature = "app-parts"))]
        None => log::warn!("`{name}` is made by name, and no part of nsh/base registers it"),
    }
}

/// `nsh/base`: the parts the page asked for (`nsh_part_*`, which it calls
/// for each the module exports before it starts anything).
#[cfg(feature = "base-full")]
fn base_set() -> Registry {
    nsh_base::registry_of(PARTS.with(|p| p.borrow().clone()))
}

thread_local! {
    /// The `nsh/base` parts `nsh_part_*` asked for.
    #[cfg(feature = "base-full")]
    static PARTS: RefCell<Vec<nsh_base::parts::Part>> = const { RefCell::new(Vec::new()) };
}

#[cfg(feature = "base-full")]
fn add_base_part(part: nsh_base::parts::Part) {
    PARTS.with(|p| {
        let mut parts = p.borrow_mut();
        if !parts.iter().any(|q| std::ptr::fn_addr_eq(*q, part)) {
            parts.push(part);
        }
    });
}

/// Exports one `nsh_part_<name>` per part of `nsh/base`: the page calls
/// those of the parts its app uses, and a runtime linked for the app keeps
/// only the parts it exports. The list must name every part of
/// [`nsh_base::parts::ALL`] (checked at compile time): a part without its
/// gate is never registered, and an app importing one of its exports fails
/// to link ("does not provide an export named …").
///
/// `core` registers [`nsh_base::parts::core_base`] (the `Scrollbar` and
/// `AlertDialog` modules and the built-in scroll bar factory); each control
/// family in `core` has its own gate in [`base_control_parts!`].
macro_rules! base_parts {
    (core => $core_export:ident, $($name:ident => $export:ident),* $(,)?) => {
        #[cfg(feature = "base-full")]
        const _: () = assert!(
            covers_every_part(&["core", $(stringify!($name)),*]),
            "base_parts! must list every part of nsh_base::parts::ALL",
        );
        /// Adds `nsh/base`'s core modules and built-in scroll bars to the
        /// apps started from now on.
        #[cfg(feature = "base-full")]
        #[unsafe(no_mangle)]
        pub extern "C" fn $core_export() {
            add_base_part(nsh_base::parts::core_base as nsh_base::parts::Part);
        }
        $(
        /// Adds this part of `nsh/base` to the apps started from now on.
        #[cfg(feature = "base-full")]
        #[unsafe(no_mangle)]
        pub extern "C" fn $export() {
            add_base_part(nsh_base::parts::$name as nsh_base::parts::Part);
        }
        )*
    };
}

/// Exports one `nsh_part_<control>` per control family of `nsh/base`'s core
/// ([`nsh_base::parts::CONTROL_PART_NAMES`], checked at compile time).
macro_rules! base_control_parts {
    ($($name:ident => $export:ident),* $(,)?) => {
        #[cfg(feature = "base-full")]
        const _: () = assert!(
            covers_every_control_part(&[$(stringify!($name)),*]),
            "base_control_parts! must list every family of nsh_base::parts::CONTROL_PART_NAMES",
        );
        $(
        /// Adds this core control family of `nsh/base` to the apps started
        /// from now on.
        #[cfg(feature = "base-full")]
        #[unsafe(no_mangle)]
        pub extern "C" fn $export() {
            add_base_part(nsh_base::parts::controls::$name as nsh_base::parts::Part);
        }
        )*
    };
}

/// Whether `a` and `b` are equal byte for byte (const helper).
#[cfg(feature = "base-full")]
const fn same_str(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// Whether `names` are exactly the parts of [`nsh_base::parts::ALL`].
#[cfg(feature = "base-full")]
const fn covers_every_part(names: &[&str]) -> bool {
    let all = nsh_base::parts::ALL;
    if names.len() != all.len() {
        return false;
    }
    let mut i = 0;
    while i < all.len() {
        let mut j = 0;
        let mut found = false;
        while j < names.len() {
            found |= same_str(all[i].0, names[j]);
            j += 1;
        }
        if !found {
            return false;
        }
        i += 1;
    }
    true
}

/// Whether `names` are exactly [`nsh_base::parts::CONTROL_PART_NAMES`].
#[cfg(feature = "base-full")]
const fn covers_every_control_part(names: &[&str]) -> bool {
    let all = nsh_base::parts::CONTROL_PART_NAMES;
    if names.len() != all.len() {
        return false;
    }
    let mut i = 0;
    while i < all.len() {
        let mut j = 0;
        let mut found = false;
        while j < names.len() {
            found |= same_str(all[i], names[j]);
            j += 1;
        }
        if !found {
            return false;
        }
        i += 1;
    }
    true
}

base_parts!(
    core => nsh_part_core,
    menu => nsh_part_menu,
    overlays => nsh_part_overlays,
    select => nsh_part_select,
    command => nsh_part_command,
    combobox => nsh_part_combobox,
    toast => nsh_part_toast,
    pickers => nsh_part_pickers,
    color_picker => nsh_part_color_picker,
    emoji_picker => nsh_part_emoji_picker,
    carousel => nsh_part_carousel,
    tree => nsh_part_tree,
    fields => nsh_part_fields,
    text_view => nsh_part_text_view,
    editor => nsh_part_editor,
    diff => nsh_part_diff,
    rich_editor => nsh_part_rich_editor,
    data_table => nsh_part_data_table,
    table => nsh_part_table,
    dock => nsh_part_dock,
    resizable => nsh_part_resizable,
    plot => nsh_part_plot,
    term => nsh_part_term,
);

base_control_parts!(
    accordion => nsh_part_accordion,
    avatar => nsh_part_avatar,
    button => nsh_part_button,
    link => nsh_part_link,
    checkbox => nsh_part_checkbox,
    collapsible => nsh_part_collapsible,
    pagination => nsh_part_pagination,
    radio => nsh_part_radio,
    slider => nsh_part_slider,
    scrollbar => nsh_part_scrollbar,
    switch => nsh_part_switch,
    progress => nsh_part_progress,
    tabs => nsh_part_tabs,
    toggle => nsh_part_toggle,
    title_bar => nsh_part_title_bar,
    toolbar => nsh_part_toolbar,
);

/// Makes `TextView`'s formulas typeset: no app imports this. A published
/// runtime keeps it in a side module the page loads for the first formula.
#[cfg(feature = "base-full")]
#[unsafe(no_mangle)]
pub extern "C" fn nsh_feature_math() {
    nsh_base::text_view::install_math();
}

/// Links the decoder of WOFF and WOFF2 fonts (`wuff`, with brotli's
/// dictionary). The page calls it, as every gate the module exports; a
/// runtime published for an app keeps it in the main module when the app's
/// first screen registers such a font, in a side module the page loads for
/// the first one otherwise, or leaves it out ([`request_woff`]).
#[unsafe(no_mangle)]
pub extern "C" fn nsh_feature_woff() {
    // `black_box`: as in `nsh_feature_shader`, without it LTO calls the one
    // function the slot ever holds directly and keeps the decoder in a main
    // module published without the gate.
    nsh_core::woff::set_decoder(std::hint::black_box(
        nsh_core::woff::decode as nsh_core::woff::Decode,
    ));
}

/// Links image header inspection (`imagesize`) for `Natural::of` and
/// `PickedFile`. The page calls it, as every gate the module exports; a
/// runtime published for an app keeps it in the main module when the entry
/// uses images, pickers, or file drop, in a side module when only a lazy
/// chunk does, or leaves it out.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_feature_imagesize() {
    // `black_box`: as in `nsh_feature_woff`, without it LTO devirtualizes
    // the slot and keeps `imagesize` in a main module published without the
    // gate.
    nsh_core::image_header::set_reader(
        std::hint::black_box(nsh_core::image_header::read_size as nsh_core::image_header::ReadSize),
        std::hint::black_box(nsh_core::image_header::sniff as nsh_core::image_header::Sniff),
    );
}

/// Links the `fs/promises` runtime module and browser OPFS filesystem
/// service. The page calls it as every gate the module exports; a runtime
/// published for an app keeps it in the main module when the entry imports
/// `fs/promises`, in a side module when only a lazy chunk imports named or
/// default exports from `fs/promises`, or leaves it out.
#[cfg(feature = "browser-core")]
#[unsafe(no_mangle)]
pub extern "C" fn nsh_std_fs() {
    // `black_box`: prevents LTO from devirtualizing the slots and keeping
    // `runtime::fs` and `filesystem` in a main module published without the gate.
    FS_REGISTRY.with(|slot| {
        slot.set(Some(std::hint::black_box(
            nsh_core::runtime::fs_registry as FsRegistryFn,
        )));
    });
    FS_FACTORY.with(|slot| {
        slot.set(Some(std::hint::black_box(filesystem::open as FsFactoryFn)));
    });
    FS_REPLY.with(|slot| {
        slot.set(Some(std::hint::black_box(filesystem::reply as FsReplyFn)));
    });
}

/// Receives an OPFS operation result and resumes the engine.
///
/// # Safety
/// Both input regions are allocated by `nsh_alloc` and valid for their lengths.
#[cfg(feature = "browser-core")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_filesystem_reply(
    id: u32,
    p: *const u8,
    l: usize,
    bp: *const u8,
    bl: usize,
) -> f64 {
    let Some(reply) = FS_REPLY.with(Cell::get) else {
        return -1.0;
    };
    // SAFETY: guaranteed by the caller.
    let json = unsafe { string(p, l) };
    // SAFETY: guaranteed by the caller.
    let bytes = unsafe { bytes(bp, bl) };
    reply(id, &json, bytes)
}

/// Asks the page for the WOFF decoder, which a font needs and this runtime
/// was published without: it loads the gate's side module (or runs the gate
/// a module published whole has), then [`nsh_after_gate`]. Fonts registered
/// until then wait in the core.
fn request_woff() {
    ffi::load_data("feature:woff");
}

#[cfg(feature = "browser-core")]
type AudioRegistryFn = fn() -> Registry;
#[cfg(feature = "browser-core")]
type EncodeAudioFn = fn(&mut encode::Out, u32, &nsh_core::audio::AudioCommand);
#[cfg(feature = "browser-core")]
type AudioPayloadFn = fn(&serde_json::Value) -> nsh_core::EventPayload;

#[cfg(feature = "browser-core")]
thread_local! {
    static AUDIO_REGISTRY: Cell<Option<AudioRegistryFn>> = const { Cell::new(None) };
    static ENCODE_AUDIO: Cell<Option<EncodeAudioFn>> = const { Cell::new(None) };
    static AUDIO_PAYLOAD: Cell<Option<AudioPayloadFn>> = const { Cell::new(None) };
}

/// Links `Sound` and `AudioPlayer` (`nsh_core::runtime::audio`) together with
/// the web runtime's audio command encoder and event decoder. The page calls
/// it, as every gate the module exports; a runtime published for an app keeps
/// it in the main module when the entry imports `Sound` or `AudioPlayer`, in
/// a side module when only a lazy chunk does, or leaves it out otherwise.
#[cfg(feature = "browser-core")]
#[unsafe(no_mangle)]
pub extern "C" fn nsh_feature_audio() {
    // `black_box`: as in `nsh_feature_shader`, without it LTO calls the one
    // function each slot ever holds directly and keeps audio in a main module
    // published without the gate.
    AUDIO_REGISTRY.with(|s| {
        s.set(Some(std::hint::black_box(
            nsh_core::runtime::audio_registry as AudioRegistryFn,
        )))
    });
    ENCODE_AUDIO.with(|s| {
        s.set(Some(std::hint::black_box(
            encode::encode_audio as EncodeAudioFn,
        )))
    });
    AUDIO_PAYLOAD.with(|s| {
        s.set(Some(std::hint::black_box(
            event::audio_payload as AudioPayloadFn,
        )))
    });
}

/// The gated `Sound` and `AudioPlayer` registry when [`nsh_feature_audio`]
/// has run.
#[cfg(feature = "browser-core")]
pub(crate) fn audio_registry() -> Option<Registry> {
    AUDIO_REGISTRY.with(|s| s.get()).map(|build| build())
}

/// Encodes an audio command when audio is linked (always in Rust-only apps;
/// after [`nsh_feature_audio`] in browser apps).
pub(crate) fn encode_audio_command(
    out: &mut encode::Out,
    id: u32,
    command: &nsh_core::audio::AudioCommand,
) {
    #[cfg(feature = "browser-core")]
    if let Some(encode) = ENCODE_AUDIO.with(|s| s.get()) {
        encode(out, id, command);
    }
    #[cfg(not(feature = "browser-core"))]
    encode::encode_audio(out, id, command);
}

/// Decodes an `onAudio` event payload when [`nsh_feature_audio`] has run.
#[cfg(feature = "browser-core")]
pub(crate) fn decode_audio_payload(value: &serde_json::Value) -> nsh_core::EventPayload {
    match AUDIO_PAYLOAD.with(|s| s.get()) {
        Some(decode) => decode(value),
        None => nsh_core::EventPayload::None,
    }
}

#[cfg(feature = "browser-core")]
type MediaSessionRegistryFn = fn() -> Registry;
#[cfg(feature = "browser-core")]
type EncodeMediaSessionFn =
    fn(&mut encode::Out, u32, &nsh_core::media_session::MediaSessionCommand);

#[cfg(feature = "browser-core")]
thread_local! {
    static MEDIA_SESSION_REGISTRY: Cell<Option<MediaSessionRegistryFn>> = const { Cell::new(None) };
    static ENCODE_MEDIA_SESSION: Cell<Option<EncodeMediaSessionFn>> = const { Cell::new(None) };
}

/// Links `MediaSession` (`nsh_core::runtime::media_session`) together with the
/// web runtime's media-session command encoder. Kept in the main module when
/// the entry imports `MediaSession` (or `nsh` whole), in a side module when
/// only a lazy chunk does, or omitted otherwise.
#[cfg(feature = "browser-core")]
#[unsafe(no_mangle)]
pub extern "C" fn nsh_feature_media_session() {
    MEDIA_SESSION_REGISTRY.with(|s| {
        s.set(Some(std::hint::black_box(
            nsh_core::runtime::media_session_registry as MediaSessionRegistryFn,
        )))
    });
    ENCODE_MEDIA_SESSION.with(|s| {
        s.set(Some(std::hint::black_box(
            encode::encode_media_session as EncodeMediaSessionFn,
        )))
    });
}

/// The gated `MediaSession` registry when [`nsh_feature_media_session`] has run.
#[cfg(feature = "browser-core")]
pub(crate) fn media_session_registry() -> Option<Registry> {
    MEDIA_SESSION_REGISTRY.with(Cell::get).map(|build| build())
}

/// Encodes a media-session command when linked (always in Rust-only apps;
/// after [`nsh_feature_media_session`] in browser apps).
pub(crate) fn encode_media_session_command(
    out: &mut encode::Out,
    id: u32,
    command: &nsh_core::media_session::MediaSessionCommand,
) {
    #[cfg(feature = "browser-core")]
    if let Some(encode) = ENCODE_MEDIA_SESSION.with(Cell::get) {
        encode(out, id, command);
    }
    #[cfg(not(feature = "browser-core"))]
    encode::encode_media_session(out, id, command);
}

/// `nsh/base` in the lite runtime (feature `base-full` off): its controls
/// (the core and the parts split from it), so the larger parts' code stays
/// out of the module. A Rust app's runtime (`rust-parts`) has none.
#[cfg(not(any(feature = "base-full", feature = "rust-parts")))]
fn base_set() -> Registry {
    use nsh_base::parts::{self, Part};
    nsh_base::registry_of([
        parts::core as Part,
        parts::menu,
        parts::overlays,
        parts::select,
        parts::command,
        parts::combobox,
        parts::toast,
        parts::pickers,
        parts::color_picker,
        parts::carousel,
        parts::tree,
        parts::fields,
    ])
}

/// Makes this module an app's web runtime that serves `$sets` (an
/// expression giving the `Vec<Registry>` of `nsh/base` and the app's own
/// Rust components): `nsh` builds one for apps with `"rust"` in `nsh.json`.
/// It exports `nsh_app_init`, which `nsh.js` calls once the module is
/// instantiated.
#[macro_export]
macro_rules! ui_sets {
    ($sets:expr) => {
        /// Registers the app's UI sets (`nsh.js` calls it first).
        #[unsafe(no_mangle)]
        pub extern "C" fn nsh_app_init() {
            $crate::set_ui_sets($sets);
        }
    };
}

/// Exports `$export`, the gate of one of the app's own UI sets (`$set`, an
/// expression giving its [`Registry`]): `nsh.js` calls it as it calls the
/// `nsh_part_*` of `nsh/base`'s parts, and a runtime linked for the app
/// (`nsh package`) keeps only the gates of the sets it imports. `nsh`
/// names it `nsh_ui_set_<specifier>` (non-alphanumerics as `_`).
#[macro_export]
macro_rules! ui_set {
    ($export:ident, $set:expr) => {
        /// Adds this UI set of the app to the apps started from now on.
        #[unsafe(no_mangle)]
        pub extern "C" fn $export() {
            $crate::add_ui_set($set);
        }
    };
}

/// Exports `$export`, the gate of part `$part` of the app's UI set
/// imported as `$specifier` (`#[native_module]`), the set's
/// `$index`th: `$register` is the part's function, named on its own so
/// that the runtime links, and `nsh package` splits off, only its part's
/// code. `nsh.js` calls it as it calls [`ui_set!`]'s gates; the parts of
/// one set make up one set ([`add_ui_set_part`]): before the app starts,
/// parts register in `$index` order; a part added after joins the running
/// set last, whatever its `$index`. `nsh` names it
/// `nsh_ui_set_<specifier>__<part>`.
///
/// Only the code `nsh` generates uses it; it may change.
#[doc(hidden)]
#[macro_export]
macro_rules! ui_set_part {
    ($export:ident, $specifier:literal, $part:literal, $index:literal, $register:path) => {
        /// Adds this part of one of the app's UI sets to the apps started
        /// from now on.
        #[unsafe(no_mangle)]
        pub extern "C" fn $export() {
            $crate::add_ui_set_part($specifier, $part, $index, $register);
        }
    };
}

/// Sets the Rust app [`nsh_start_rust`] runs: `root` makes its root
/// component (with its theme), each time the page starts it.
pub fn set_root(root: impl Fn() -> nsh_core::element::Root + 'static) {
    ROOT.with(|r| *r.borrow_mut() = Some(Box::new(root)));
}

/// Makes this module the web runtime of a Rust app (`nsh.json` `"root"`):
/// it serves `$sets` (`nsh/base` and the app's own set) and runs the
/// root component `$root` makes (an expression giving a
/// [`nsh_core::element::Root`]) when the page calls [`nsh_start_rust`]. Built
/// without the feature `browser-core`, the module runs no TSX: the app is
/// Rust from start to end. Exports `nsh_app_init`, as [`ui_sets!`].
#[macro_export]
macro_rules! rust_app {
    ($sets:expr, $root:expr) => {
        /// Registers the app's UI sets and root (`nsh.js` calls it first).
        #[unsafe(no_mangle)]
        pub extern "C" fn nsh_app_init() {
            $crate::set_ui_sets($sets);
            $crate::set_root(|| $root);
        }
    };
}

struct Running {
    engine: LocalEngine<Rc<WebTextEngine>>,
    /// The core's text engine, whose measurements go stale when a font
    /// finishes loading.
    text: Rc<WebTextEngine>,
    control: EngineControl,
    animation: UiAnimation,
    /// JS asked for a display frame (`requestAnimationFrame`).
    js_frame: bool,
    /// The surface's environment (window, appearance).
    environment: Environment,
    /// The in-memory images (`data:` URIs, blobs) the page has blob URLs
    /// of, by URI, while a view's source holds their bytes.
    inline_images: nsh_core::image::InlineImages,
    shader_layers: encode::ShaderLayers,
}

struct Sink;

impl MountSink for Sink {
    /// Tab follows the tree, not the DOM order `zIndex` changes (#6276).
    fn needs_tree_order_on_restack(&self) -> bool {
        true
    }

    fn submit(&self, batch: MountBatch) {
        #[cfg(feature = "dev")]
        TEST_MODEL.with(|m| {
            if let Some(model) = &*m.borrow() {
                model.apply(&batch);
            }
        });
        BATCHES.with(|b| b.borrow_mut().push(batch));
    }

    fn report_error(&self, message: &str) {
        #[cfg(feature = "dev")]
        TEST_MODEL.with(|m| {
            if let Some(model) = &*m.borrow() {
                model.error(message);
            }
        });
        ffi::report_error(message);
    }

    fn request_frame(&self) {
        FRAME_REQUESTED.with(|f| f.set(true));
    }
}

/// Bundled files the page preloaded (fonts, images drawn on a canvas); the
/// others are downloaded from where the page serves them.
struct PageAssets;

impl Assets for PageAssets {
    fn read(&self, uri: &str) -> Result<Vec<u8>, String> {
        ffi::read_asset(uri).ok_or_else(|| format!("{uri} is not available on the web"))
    }

    fn url(&self, uri: &str) -> Option<String> {
        uri.starts_with("asset:/").then(|| ffi::asset_url(uri))
    }
}

struct Logger;

impl log::Log for Logger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            ffi::log(record.level(), &record.args().to_string());
        }
    }

    fn flush(&self) {}
}

static LOGGER: Logger = Logger;

/// Memory for JS to write strings and bytes into: freed by
/// [`nsh_dealloc`], or taken over as a `Vec<u8>` ([`owned`]).
#[unsafe(no_mangle)]
pub extern "C" fn nsh_alloc(len: usize) -> *mut u8 {
    let layout = alloc_layout(len);
    // SAFETY: the layout is at least one byte.
    let ptr = unsafe { std::alloc::alloc(layout) };
    if ptr.is_null() {
        std::alloc::handle_alloc_error(layout);
    }
    ptr
}

/// The layout of [`nsh_alloc`]'s `len` bytes: a `Vec<u8>` of capacity
/// `len.max(1)`, which [`owned`] rebuilds.
fn alloc_layout(len: usize) -> std::alloc::Layout {
    std::alloc::Layout::array::<u8>(len.max(1)).expect("an allocation within the address space")
}

/// Frees what [`nsh_alloc`] returned.
///
/// # Safety
///
/// `ptr` and `len` come from one [`nsh_alloc`] call, freed once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_dealloc(ptr: *mut u8, len: usize) {
    // SAFETY: the caller passes what `nsh_alloc` returned for `len`.
    unsafe { std::alloc::dealloc(ptr, alloc_layout(len)) };
}

/// The `len` bytes JS wrote into one [`nsh_alloc`]`(len)`, taken over
/// without a copy: a file's bytes are as large as the files a pick or a
/// drop reads, so they stay where JS put them.
///
/// # Safety
///
/// `ptr` comes from one [`nsh_alloc`]`(len)` call, all `len` bytes written,
/// and is neither freed nor taken over again.
unsafe fn owned(ptr: *mut u8, len: usize) -> Vec<u8> {
    // SAFETY: `nsh_alloc` allocated `ptr` with the global allocator as an
    // array of `len.max(1)` bytes (`alloc_layout`), the layout of a
    // `Vec<u8>` of that capacity; the caller wrote `len` of them and hands
    // the allocation over.
    unsafe { Vec::from_raw_parts(ptr, len, len.max(1)) }
}

/// The files `nsh.js` hands over in memory of their own (`withFiles`):
/// `table..table + count * 8` holds each one's pointer and length as
/// little-endian `u32`s, in order. Each is taken over ([`owned`]); the
/// table stays the caller's.
///
/// # Safety
///
/// `table` is memory from [`nsh_alloc`] holding `count` pairs, each one
/// an allocation [`owned`] may take over.
unsafe fn owned_files(table: *const u8, count: usize) -> Vec<Vec<u8>> {
    // SAFETY: guaranteed by the caller.
    let table = unsafe { bytes(table, count * 8) };
    let (pairs, _) = table.as_chunks::<8>();
    pairs
        .iter()
        .map(|&[p0, p1, p2, p3, l0, l1, l2, l3]| {
            let ptr = u32::from_le_bytes([p0, p1, p2, p3]) as usize as *mut u8;
            let len = u32::from_le_bytes([l0, l1, l2, l3]) as usize;
            // SAFETY: guaranteed by the caller.
            unsafe { owned(ptr, len) }
        })
        .collect()
}

/// # Safety
///
/// `ptr..ptr + len` is memory from [`nsh_alloc`] holding `len` bytes.
unsafe fn bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if len == 0 {
        return &[];
    }
    // SAFETY: guaranteed by the caller.
    unsafe { std::slice::from_raw_parts(ptr, len) }
}

/// # Safety
///
/// As [`bytes`].
unsafe fn string(ptr: *const u8, len: usize) -> String {
    // SAFETY: guaranteed by the caller.
    String::from_utf8_lossy(unsafe { bytes(ptr, len) }).into_owned()
}

/// Hands the asset JS was asked for (`read_asset`) back.
///
/// # Safety
///
/// `ptr..ptr + len` is memory from [`nsh_alloc`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_asset_bytes(ptr: *const u8, len: usize) {
    // SAFETY: guaranteed by the caller.
    let data = unsafe { bytes(ptr, len) }.to_vec();
    ASSET.with(|a| *a.borrow_mut() = Some(data));
}

/// How the page reaches the network (`network()`): the page's
/// `{ kind, expensive, constrained }`, a kind it does not name unknown. A
/// browser does not say whether the user lets the app use cellular data.
fn web_network(value: &serde_json::Value) -> nsh_core::platform::Network {
    let kind = value
        .get("kind")
        .and_then(|v| v.as_str())
        .and_then(nsh_core::platform::NetworkKind::parse)
        .unwrap_or_default();
    let flag = |k: &str| value.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
    nsh_core::platform::Network::new(kind)
        .expensive(flag("expensive"))
        .constrained(flag("constrained"))
}

fn environment(width: f32, height: f32, dark: bool, pixel_ratio: f32) -> Environment {
    Environment {
        window: nsh_core::Size::new(nsh_core::Points(width), nsh_core::Points(height)),
        color_scheme: if dark {
            ColorScheme::Dark
        } else {
            ColorScheme::Light
        },
        pixel_ratio,
        ..page()
    }
}

/// The page's environment as last reported (`os` is the web's).
fn page() -> Environment {
    PAGE.with(Cell::get).unwrap_or(Environment {
        os: Os::Web,
        // Browsers' screen readers follow `aria-activedescendant`.
        reads_active_descendants: true,
        // `nsh.js` `renderCanvas`: a 2D canvas of the page's own.
        canvas_render: true,
        ..Environment::default()
    })
}

/// What the page knows about the user and the device, as JSON: `idiom`
/// (`"phone"`, `"pad"`, `"desktop"`), `locale` (a BCP 47 tag), `rtl`,
/// `reduceMotion`, `accentColor` (`{ light, dark }` hex colors, `null`
/// without one), `fontScale`, `uiScale` (the page's interface zoom over
/// the app: `Core::set_ui_scale`), `pixelRatio`, `safeArea` (`[top, right,
/// bottom, left]`), `keyboard` (the height the on-screen keyboard
/// covers), `appleKeyboard` (the browser runs on an Apple platform: its
/// shortcuts are Apple's), `network` (`{ kind, expensive, constrained }`:
/// `network()`, from `navigator.onLine` and `navigator.connection`),
/// `host` (the page answers `nsh/host` calls:
/// `createPlayer`'s `host`), `screenColor` (the browser has an
/// `EyeDropper`) and `shaders` (`false` once a shader view found no
/// WebGL 2); missing keys keep their value. Called before the app starts
/// and on every change; the idiom and `host` are the ones at start, as on every
/// platform. Returns the pump delay.
///
/// # Safety
///
/// `ptr..ptr + len` is memory from [`nsh_alloc`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_environment(ptr: *const u8, len: usize) -> f64 {
    // SAFETY: guaranteed by the caller.
    let json = unsafe { string(ptr, len) };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&json) else {
        return pump();
    };
    let mut env = page();
    let num = |k: &str| value.get(k).and_then(|v| v.as_f64()).map(|v| v as f32);
    let flag = |k: &str| value.get(k).and_then(|v| v.as_bool());
    if let Some(idiom) = value.get("idiom").and_then(|v| v.as_str()) {
        env.idiom = match idiom {
            "desktop" => Idiom::Desktop,
            "pad" => Idiom::Pad,
            _ => Idiom::Phone,
        };
    }
    if let Some(locale) = value
        .get("locale")
        .and_then(|v| v.as_str())
        .and_then(nsh_core::platform::Locale::parse)
    {
        env.locale = locale;
    }
    if let Some(languages) = value
        .get("languages")
        .and_then(|v| v.as_array())
        .and_then(|tags| {
            nsh_core::platform::Languages::parse(tags.iter().filter_map(|t| t.as_str()))
        })
    {
        env.locale_settings.languages = languages;
    }
    if let Some(regional) = value.get("regional") {
        // The region's preferences, with the browser's hour cycle and first
        // day of the week where it has them.
        let locale = regional.get("locale").and_then(|v| v.as_str());
        let parsed =
            nsh_core::platform::LocaleSettings::parse(locale.unwrap_or(env.locale.as_str()));
        let preferences = &mut env.locale_settings;
        preferences.hour_cycle = parsed.hour_cycle;
        preferences.short_date_pattern = parsed.short_date_pattern;
        preferences.first_day_of_week = parsed.first_day_of_week;
        preferences.measurement_system = parsed.measurement_system;
        preferences.temperature_unit = parsed.temperature_unit;
        if let Some(cycle) = regional
            .get("hourCycle")
            .and_then(|v| v.as_str())
            .and_then(nsh_core::platform::HourCycle::parse)
        {
            preferences.hour_cycle = cycle;
        }
        if let Some(day) = regional
            .get("firstDay")
            .and_then(|v| v.as_u64())
            .and_then(|d| u8::try_from(d).ok())
            .and_then(nsh_core::platform::Weekday::from_number)
        {
            preferences.first_day_of_week = day;
        }
    }
    if let Some(zone) = value
        .get("timeZone")
        .and_then(|v| v.as_str())
        .and_then(nsh_core::platform::TimeZone::parse)
    {
        env.locale_settings.time_zone = zone;
    }
    env.rtl = flag("rtl").unwrap_or(env.rtl);
    env.apple_keyboard = flag("appleKeyboard").unwrap_or(env.apple_keyboard);
    env.reduce_motion = flag("reduceMotion").unwrap_or(env.reduce_motion);
    if let Some(accent) = value.get("accentColor") {
        let shade = |scheme: &str| {
            accent
                .get(scheme)
                .and_then(|v| v.as_str())
                .and_then(|hex| nsh_core::Hsla::parse_hex(hex).ok())
        };
        env.accent_color = shade("light")
            .zip(shade("dark"))
            .map(|(light, dark)| nsh_core::element::AdaptiveColor::new(light, dark));
    }
    if let Some(scale) = num("fontScale").filter(|s| *s > 0.0) {
        env.font_scale = scale;
    }
    if let Some(scale) = num("uiScale") {
        env.ui_scale = nsh_core::platform::clamp_ui_scale(scale);
    }
    if let Some(ratio) = num("pixelRatio").filter(|r| *r > 0.0) {
        env.pixel_ratio = ratio;
    }
    if let Some([top, right, bottom, left]) = value
        .get("safeArea")
        .and_then(|v| v.as_array())
        .filter(|a| a.len() == 4)
        .map(|a| [0, 1, 2, 3].map(|i| a[i].as_f64().unwrap_or(0.0) as f32))
    {
        env.safe_area = nsh_core::Edges {
            top,
            right,
            bottom,
            left,
        }
        .map(|&v| nsh_core::Points(v));
    }
    env.keyboard_height = Points(num("keyboard").unwrap_or(env.keyboard_height.0));
    env.host = flag("host").unwrap_or(env.host);
    env.lifecycle = match value.get("lifecycle").and_then(|v| v.as_str()) {
        Some("background") => Lifecycle::Background,
        Some("inactive") => Lifecycle::Inactive,
        Some(_) => Lifecycle::Active,
        None => env.lifecycle,
    };
    if let Some(network) = value.get("network") {
        env.network = web_network(network);
    }
    env.screen_color = flag("screenColor").unwrap_or(env.screen_color);
    env.clipboard_write_result = flag("clipboardWriteResult").unwrap_or(env.clipboard_write_result);
    env.notifications = flag("notifications").unwrap_or(env.notifications);
    env.media_session = flag("mediaSession").unwrap_or(env.media_session);
    env.audio = flag("audio").unwrap_or(env.audio);
    env.shaders = flag("shaders").unwrap_or(env.shaders);
    PAGE.with(|p| p.set(Some(env)));
    send(|app| {
        let e = &mut app.environment;
        e.locale = env.locale;
        e.locale_settings = env.locale_settings;
        e.rtl = env.rtl;
        e.apple_keyboard = env.apple_keyboard;
        e.reduce_motion = env.reduce_motion;
        e.accent_color = env.accent_color;
        e.font_scale = env.font_scale;
        e.ui_scale = env.ui_scale;
        let rescaled = e.pixel_ratio != env.pixel_ratio;
        e.pixel_ratio = env.pixel_ratio;
        e.safe_area = env.safe_area;
        e.keyboard_height = env.keyboard_height;
        e.lifecycle = env.lifecycle;
        e.network = env.network;
        e.screen_color = env.screen_color;
        e.clipboard_write_result = env.clipboard_write_result;
        e.notifications = env.notifications;
        e.media_session = env.media_session;
        e.audio = env.audio;
        e.shaders = env.shaders;
        app.control.set_environment(app.environment);
        // Text is measured as the DOM draws it (`measureWidth` in
        // `nsh.js`): a hinted font's widths and emoji change with the
        // pixel ratio.
        if rescaled {
            app.text.clear_caches();
            app.control.fonts_changed();
        }
    })
}

/// Starts the Rust app this module was built for ([`rust_app!`]) in a
/// `width` × `height` surface: its root component, with no bundle. Returns
/// the delay (ms) until [`nsh_pump`] is due, or -1 (no app is registered).
#[unsafe(no_mangle)]
pub extern "C" fn nsh_start_rust(width: f32, height: f32, dark: u32, pixel_ratio: f32) -> f64 {
    init();
    let Some(root) = ROOT.with(|r| r.borrow().as_ref().map(|make| make())) else {
        ffi::report_error("this runtime has no Rust app (`rust_app!`)");
        return -1.0;
    };
    APP.with(|a| a.borrow_mut().take());
    let environment = environment(width, height, dark != 0, pixel_ratio);
    run(
        App::Rust(root),
        width,
        height,
        environment,
        Limits::standalone(),
    )
}

/// Sets up logging, panics and the runtime's data once.
fn init() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        let _ = log::set_logger(&LOGGER);
        log::set_max_level(log::LevelFilter::Info);
        std::panic::set_hook(Box::new(|info| {
            ffi::report_panic(&format!("nsh panicked: {info}"));
        }));
        // What this module leaves out (the syntaxes) comes from the page.
        nsh_core::runtime_data::set_loader(ffi::load_data);
        // The WOFF decoder, when a font needs it and the gate has not run.
        nsh_core::woff::set_requester(request_woff);
        // URL parsing through the browser's `URL`, so a blank app leaves
        // `url`, `idna` and ICU's normalization tables out.
        nsh_core::url_host::set_parser(ffi::parse_url);
        // The parts of `nsh/base` a Rust app makes components of by name.
        #[cfg(feature = "rust-parts")]
        nsh_core::set_part_requester(request_part);
    });
}

/// Hands over the runtime's data `name` that the page fetched for
/// `load_data` (`nsh_core::runtime_data`): its bytes when `ok` is 1; with 0
/// the page has no such file or it did not load. Returns the delay (ms)
/// until [`nsh_pump`] is due, or -1.
///
/// # Safety
///
/// Both ranges are memory from [`nsh_alloc`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_data(
    name: *const u8,
    name_len: usize,
    ptr: *const u8,
    len: usize,
    ok: u32,
) -> f64 {
    // SAFETY: guaranteed by the caller.
    let (name, data) = unsafe { (string(name, name_len), bytes(ptr, len)) };
    nsh_core::runtime_data::deliver(&name, (ok != 0).then(|| data.to_vec()));
    pump()
}

/// Starts `app` in the page's surface.
fn run(app: App, width: f32, height: f32, environment: Environment, limits: Limits) -> f64 {
    // Whatever ran before defined classes for views this app does not have.
    encode::forget_classes();
    let storage =
        BASE_URL.with(|b| storage::LocalStorage::open(app.app_id(), b.borrow().as_deref()));
    #[cfg(feature = "browser-core")]
    let filesystem = {
        let namespace = BASE_URL.with(|b| {
            nsh_engine::local_storage_prefix(app.app_id(), b.borrow().as_deref().unwrap_or(""))
        });
        FS_NAMESPACE.with(|slot| *slot.borrow_mut() = Some(namespace.clone()));
        open_filesystem(&namespace)
    };
    #[cfg(not(feature = "browser-core"))]
    let filesystem = None;
    #[allow(unused_mut)]
    let mut config = EngineConfig {
        app,
        viewport: Size::new(Points(width), Points(height)),
        trace: false,
        content_culling: false,
        network: Some(std::sync::Arc::new(net::WebNetwork)),
        websocket: Some(std::sync::Arc::new(websocket::BrowserWebSocket)),
        refuse_connections: None,
        assets: Some(std::sync::Arc::new(PageAssets)),
        environment,
        // NSH draws no header: a page's `header` sits at its top.
        header_heights: nsh_core::NO_NATIVE_HEADER,
        limits,
        ui_sets: ui_sets(),
        runtime: None,
        support_dir: Some("/app-data".into()),
        data_dir: None,
        // The browser keeps what it downloads in its HTTP cache.
        cache: nsh_engine::CacheOptions::off(),
        filesystem,
        storage: Some(storage),
        clock: Default::default(),
        context: Default::default(),
        pinned: Default::default(),
        clipboard: None,
        host: {
            let host = nsh_engine::HostChannel::new();
            let params = HOST_PARAMS.with(|p| std::mem::take(&mut *p.borrow_mut()));
            if !params.is_empty() {
                host.set_params(params);
            }
            host
        },
        picker: None,
        audio: None,
        windows: None,
        login_item: None,
    };
    // A test session's app: the test's storage, network and trace.
    #[cfg(feature = "dev")]
    TEST_MODEL.with(|m| {
        if let Some(model) = &*m.borrow() {
            model.set_up_engine(&mut config);
        }
    });
    let text = Rc::new(WebTextEngine::default());
    // The page's address, there before the app's code runs, with the page's
    // base URL, which Rust's `set_app_url` resolves against as
    // `history.replaceState` does.
    let page = PAGE_URL.with(|u| u.borrow_mut().take()).map(|url| {
        let base = BASE_URL
            .with(|b| b.borrow().clone())
            .unwrap_or_else(|| url.clone());
        serde_json::json!({ "url": url, "page": true, "quiet": true, "base": base })
    });
    let Some(mut engine) = LocalEngine::start_with(config, text.clone(), Sink, |control| {
        if let Some(payload) = page
            && let Some(payload) = event::payload(EventKind::UrlScheme, payload)
        {
            control.dispatch_event(ROOT_ID, EventKind::UrlScheme, payload);
        }
    }) else {
        return -1.0;
    };
    // A task woken by a browser callback (a WebSocket message in an app's
    // crate, through wasm-bindgen) asks the page to pump, as input does.
    engine.set_wake(std::sync::Arc::new(ffi::request_pump));
    let control = engine.control();
    // The test moves its clock through the engine.
    #[cfg(feature = "dev")]
    TEST_MODEL.with(|m| {
        if let Some(model) = &*m.borrow() {
            model.engine_started(control.clone());
        }
    });
    APP.with(|a| {
        *a.borrow_mut() = Some(Running {
            engine,
            text,
            control,
            animation: UiAnimation::default(),
            js_frame: false,
            environment,
            inline_images: Default::default(),
            shader_layers: Default::default(),
        });
    });
    pump()
}

/// What the page calls after a gate (`nsh_part_*`, `nsh_std_*`,
/// `nsh_feature_*`, an app UI set's) ran once an app had started, as when
/// a side module loads before a chunk that needs it: the running engine
/// and its JavaScript host serve the UI sets as they are now to what is
/// mounted and imported from then on. `gate` names it (for the log and for
/// gates that need post-load wiring: `nsh_feature_woff` registers waiting
/// fonts, `nsh_feature_shader` submits waiting shaders on Rust apps, and
/// `nsh_std_fs` attaches the browser OPFS filesystem before extending
/// registries). Returns the delay (ms) until [`nsh_pump`] is due, or -1.
///
/// # Safety
///
/// `ptr..ptr + len` is memory from [`nsh_alloc`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_after_gate(ptr: *const u8, len: usize) -> f64 {
    // SAFETY: guaranteed by the caller.
    let gate = unsafe { string(ptr, len) };
    // The fonts that waited for the WOFF decoder (`request_woff`): the core
    // registers them now, or refuses them when the decoder did not load.
    if gate == "nsh_feature_woff" {
        if nsh_core::woff::take_request() {
            return send(|app| app.control.fonts_changed());
        }
        return pump();
    }
    // A Rust app's shaders that waited for their gate (`shader::note`).
    #[cfg(all(feature = "rust-parts", feature = "shader"))]
    if gate == "nsh_feature_shader" {
        let waiting = shader::gate_ran();
        if !waiting.is_empty() {
            let mut out = encode::Out::new();
            for item in &waiting {
                encode::encode(&mut out, item);
            }
            queue_submit(out);
        }
        return pump();
    }
    let running = APP.with(|a| a.borrow().is_some());
    if !running {
        return pump();
    }
    log::debug!(target: "nsh::perf", "{gate} registered after the app started");
    // Attach the browser OPFS filesystem to the running host when `nsh_std_fs`
    // loads lazily in a side module.
    #[cfg(feature = "browser-core")]
    if gate == "nsh_std_fs" {
        browser::set_filesystem(open_current_filesystem());
    }
    let sets = ui_sets();
    APP.with(|a| {
        if let Some(app) = a.borrow_mut().as_mut() {
            app.engine.extend_ui_sets(&sets);
        }
    });
    // The JavaScript host describes the new exports to the app's realm.
    #[cfg(feature = "browser-core")]
    browser::extend_registries(&sets);
    pump()
}

/// Sets the address the app started next starts at (`UrlScheme.url()`,
/// `app_url`): the page's, when the app is the page.
///
/// # Safety
///
/// `ptr..ptr + len` is memory from [`nsh_alloc`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_set_page_url(ptr: *const u8, len: usize) {
    // SAFETY: guaranteed by the caller.
    let url = unsafe { string(ptr, len) };
    PAGE_URL.with(|u| *u.borrow_mut() = Some(url));
}

/// Sets the page's URL (`document.baseURI`): relative request URLs
/// (`fetch("/api")`) of the apps started next resolve against it.
///
/// # Safety
///
/// `ptr..ptr + len` is memory from [`nsh_alloc`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_set_base_url(ptr: *const u8, len: usize) {
    // SAFETY: guaranteed by the caller.
    let url = unsafe { string(ptr, len) };
    BASE_URL.with(|b| *b.borrow_mut() = Some(url));
}

/// Sets the launch parameters of the next app the page starts (its
/// `host.params`, a JSON object; anything else is none): what the page
/// knows before the app runs, such as data it was served with, so the
/// app's first frame shows it without asking for it again.
///
/// # Safety
///
/// `ptr..ptr + len` is memory from [`nsh_alloc`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_set_host_params(ptr: *const u8, len: usize) {
    // SAFETY: guaranteed by the caller.
    let json = unsafe { string(ptr, len) };
    let params = match serde_json::from_str(&json) {
        Ok(serde_json::Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    HOST_PARAMS.with(|p| *p.borrow_mut() = params);
}

/// Compiles one module (`name`'s extension says TSX, TS, JSX or JS) to the
/// ES module the browser host runs (`runSource`), for the playground. Returns 1 when it
/// compiled, 0 for an error; [`nsh_compiled_ptr`] / [`nsh_compiled_len`]
/// give the module or the error text.
///
/// # Safety
///
/// Both ranges are memory from [`nsh_alloc`].
#[cfg(feature = "compiler")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_compile(
    name: *const u8,
    name_len: usize,
    ptr: *const u8,
    len: usize,
) -> u32 {
    // SAFETY: guaranteed by the caller.
    let (name, source) = unsafe { (string(name, name_len), string(ptr, len)) };
    let sets: Vec<nsh_core::element::description::SetDescription> = ui_sets()
        .iter()
        .flat_map(nsh_core::element::Registry::sets)
        .filter_map(nsh_core::element::description::SetDescription::of)
        .collect();
    let result = nsh_bundler::compile_module(&name, &source, &sets);
    let ok = result.is_ok();
    COMPILED.with(|c| *c.borrow_mut() = result.unwrap_or_else(|e| e));
    ok as u32
}

/// Where the text of the last [`nsh_compile`] starts.
#[cfg(feature = "compiler")]
#[unsafe(no_mangle)]
pub extern "C" fn nsh_compiled_ptr() -> *const u8 {
    COMPILED.with(|c| c.borrow().as_ptr())
}

/// The length of the text of the last [`nsh_compile`] in bytes.
#[cfg(feature = "compiler")]
#[unsafe(no_mangle)]
pub extern "C" fn nsh_compiled_len() -> usize {
    COMPILED.with(|c| c.borrow().len())
}

/// The server runs a test session (`nsh test --target web`): the app's
/// model is kept from the next bundle on, for [`nsh_test_answer`].
#[cfg(feature = "dev")]
#[unsafe(no_mangle)]
pub extern "C" fn nsh_test_start() {
    TEST_MODEL.with(|m| {
        m.borrow_mut()
            .get_or_insert_with(|| std::sync::Arc::new(nsh_testing::agent::Model::default()));
    });
}

/// Answers a test step (JSON `nsh_dev::protocol::TestStep`, `len` bytes at
/// `ptr`) from the app's model: the answer's length in bytes, its JSON at
/// [`nsh_test_answer_ptr`]: `{"done": value}`, `{"failed": message}`, or
/// `{"page": true}` when the page's views answer it (where a view is, the
/// viewport, an input's text, a dialog's buttons). A clock step runs the
/// engine first (a wait's, on a manual clock), so the page calls this
/// under its guard against re-entering the engine (`call` in `nsh.js`):
/// the batch it applies asks the engine for more (a screen's size, a focus).
///
/// # Safety
///
/// `ptr` points at `len` bytes from [`nsh_alloc`].
#[cfg(feature = "dev")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_test_answer(ptr: *const u8, len: usize) -> usize {
    // SAFETY: per the contract.
    let text = unsafe { string(ptr, len) };
    let answer = match serde_json::from_str::<nsh_dev::protocol::TestStep>(&text) {
        Err(e) => serde_json::json!({ "failed": format!("not a step: {e}") }),
        Ok(nsh_dev::protocol::TestStep::Scene {
            query: nsh_dev::protocol::SceneQuery::Animating,
        }) => {
            let animating =
                APP.with(|a| a.borrow().as_ref().is_some_and(|r| r.animation.finishing()));
            serde_json::json!({ "done": animating })
        }
        Ok(step) => {
            let model = TEST_MODEL.with(|m| m.borrow().clone());
            let answer = match model.and_then(|m| nsh_testing::agent::answer(&m, &step)) {
                Some(Ok(value)) => serde_json::json!({ "done": value }),
                Some(Err(message)) => serde_json::json!({ "failed": message }),
                None => serde_json::json!({ "page": true }),
            };
            // The engine runs on this thread: the clock or pick answer runs
            // before the step is answered, and the page then waits for what
            // comes next.
            if matches!(
                step,
                nsh_dev::protocol::TestStep::Scene {
                    query: nsh_dev::protocol::SceneQuery::Clock { .. },
                } | nsh_dev::protocol::TestStep::AnswerPick { .. }
            ) {
                pump();
                ffi::request_pump();
            }
            answer
        }
    };
    TEST_ANSWER.with(|a| {
        let mut a = a.borrow_mut();
        *a = answer.to_string();
        a.len()
    })
}

/// What the test sets the app up with (JSON `{"storage": [[key, value], …],
/// "trace": bool, "environment": {…}}`, a
/// `nsh_dev::protocol::ServerMessage::TestSetup`'s fields, `len` bytes at
/// `ptr`): the storage it starts with, whether it traces the app, and what
/// it fixes of the environment and the clipboard; its requests, and a traced app's batches, go to the
/// test over the page's socket from then on.
///
/// # Safety
///
/// `ptr` points at `len` bytes from [`nsh_alloc`].
#[cfg(feature = "dev")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_test_setup(ptr: *const u8, len: usize) {
    // SAFETY: per the contract.
    let text = unsafe { string(ptr, len) };
    let mut setup: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    let storage: Vec<(String, String)> =
        serde_json::from_value(setup["storage"].take()).unwrap_or_default();
    let trace = setup["trace"].as_bool().unwrap_or(false);
    let environment = serde_json::from_value(setup["environment"].take()).unwrap_or_default();
    let model = TEST_MODEL.with(|m| m.borrow().clone());
    if let Some(model) = model {
        model.set_up(
            storage,
            trace,
            environment,
            std::sync::Arc::new(|message: nsh_testing::agent::Outgoing| {
                if let Ok(json) = serde_json::to_string(&message.into_message()) {
                    ffi::test_send(&json);
                }
            }),
        );
    }
}

/// The test's answer to the app's request (JSON `{"id": n, "reply": …}`,
/// a `nsh_dev::protocol::ServerMessage::Fetch`'s fields, `len` bytes at
/// `ptr`).
///
/// # Safety
///
/// `ptr` points at `len` bytes from [`nsh_alloc`].
#[cfg(feature = "dev")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_test_fetch_reply(ptr: *const u8, len: usize) {
    // SAFETY: per the contract.
    let text = unsafe { string(ptr, len) };
    let Ok(mut wire) = serde_json::from_str::<serde_json::Value>(&text) else {
        return;
    };
    let id = wire["id"].as_u64();
    let reply = serde_json::from_value::<nsh_dev::protocol::FetchReply>(wire["reply"].take());
    let model = TEST_MODEL.with(|m| m.borrow().clone());
    if let (Some(model), Some(id), Ok(reply)) = (model, id, reply) {
        model.fetch_reply(id, reply);
    }
}

/// Where the text of the last [`nsh_test_answer`] starts.
#[cfg(feature = "dev")]
#[unsafe(no_mangle)]
pub extern "C" fn nsh_test_answer_ptr() -> *const u8 {
    TEST_ANSWER.with(|a| a.borrow().as_ptr())
}

/// Stops the app.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_stop() {
    APP.with(|a| a.borrow_mut().take());
    gpu::clear();
    encode::forget_classes();
    KEYMAP.with(|k| k.borrow_mut().take());
    BATCHES.with(|b| b.borrow_mut().clear());
    PLUGIN_BINARY_OUTBOX.with(|o| {
        let mut outbox = o.borrow_mut();
        outbox.1.clear();
        outbox.2.clear();
    });
    PENDING_SUBMITS.with(|p| p.borrow_mut().clear());
    #[cfg(feature = "browser-core")]
    FS_NAMESPACE.with(|n| n.borrow_mut().take());
}

/// Holds an encoded pre-pump DOM batch until [`flush`] so [`pump`] finishes
/// all text measurements before the page's DOM is mutated.
fn queue_submit(out: Out) {
    if !out.is_empty() {
        PENDING_SUBMITS.with(|p| p.borrow_mut().push(out.finish()));
    }
}

/// Applies the submitted batches: animation items to the animator, the
/// rest to the DOM.
fn flush() {
    let pending = PENDING_SUBMITS.with(|p| std::mem::take(&mut *p.borrow_mut()));
    for batch in &pending {
        ffi::submit(batch);
    }
    let batches = BATCHES.with(|b| std::mem::take(&mut *b.borrow_mut()));
    if batches.is_empty() {
        request_frames();
        return;
    }
    APP.with(|a| {
        let mut app = a.borrow_mut();
        let Some(app) = app.as_mut() else { return };
        let mut out = Out::new();
        for batch in &batches {
            for item in &batch.items {
                if app.shader_layers.update(&mut out, item) {
                    continue;
                }
                app.animation.apply(item);
                if let MountItem::Keymap(keymap) = item {
                    // A table of typed characters alone (a list's typeahead)
                    // is matched too.
                    let used = !keymap.is_empty() || keymap.takes_typed();
                    let keymap = used.then(|| keymap.clone());
                    KEYMAP.with(|k| *k.borrow_mut() = keymap);
                    continue;
                }
                match item {
                    MountItem::Image {
                        source, options, ..
                    } => {
                        for source in source.iter().chain(&options.placeholder) {
                            register_image(&mut app.inline_images, source);
                        }
                    }
                    MountItem::Command {
                        command:
                            Command::Notification(NotificationCommand::Show { notification, .. }),
                        ..
                    } => {
                        if let Some(icon) = &notification.icon {
                            register_image(&mut app.inline_images, icon);
                        }
                    }
                    _ => {}
                }
                if !matches!(
                    item,
                    MountItem::Animation(_) | MountItem::AnimationBindings { .. }
                ) {
                    encode::encode(&mut out, item);
                }
            }
        }
        for uri in app.inline_images.prune() {
            ffi::release_image(&uri);
        }
        // Bound properties follow the styles just applied: only changed,
        // newly bound, restyled, or re-inserted views emit outputs.
        app.animation.outputs(&mut out, false);
        if !out.is_empty() {
            ffi::submit(&out.finish());
        }
        finish_animations(app);
    });
    request_frames();
}

/// Hands the page the bytes of `source` when they are in memory and it does
/// not have them.
fn register_image(images: &mut nsh_core::image::InlineImages, source: &nsh_core::ImageSource) {
    let Some(data) = &source.data else { return };
    if !images.register(source) {
        return;
    }
    match data.rgba() {
        // An `<img>` shows files only: a pixel buffer goes as a PNG made for
        // the hand-over and dropped after it, not kept with the pixels.
        Some((width, height, pixels)) => ffi::image_bytes(
            &source.uri,
            &nsh_core::image::rgba_png(width, height, pixels),
        ),
        None => ffi::image_bytes(&source.uri, data),
    }
}

fn finish_animations(app: &mut Running) {
    if !app.animation.finished.is_empty() {
        let finished = std::mem::take(&mut app.animation.finished);
        app.control.animations_finished(finished);
    }
}

fn request_frames() {
    let wanted = FRAME_REQUESTED.with(|f| f.replace(false));
    let animating = APP.with(|a| {
        let mut app = a.borrow_mut();
        let Some(app) = app.as_mut() else {
            return false;
        };
        app.js_frame |= wanted;
        app.js_frame || app.animation.animating()
    });
    if animating {
        ffi::request_frame();
    }
}

/// Runs the engine; the delay (ms) until it is due again, or -1.
fn pump() -> f64 {
    let mut deadline = APP.with(|a| {
        let mut app = a.borrow_mut();
        app.as_mut().map(|app| app.engine.pump())
    });
    flush();
    // Applying the batch can queue JS ops (a host callback into the app
    // during the apply): this platform applies after the pump returns, so
    // the engine could not see them as leftover work, and they waited for
    // the next scheduled wake — the engine's deadline, which can be the
    // idle-GC deadline seconds away. Pump again while they remain, bounded
    // like the engine's own rounds; what is left then waits for a frame.
    for _ in 0..8 {
        let pending = APP.with(|a| {
            let mut app = a.borrow_mut();
            app.as_mut().is_some_and(|app| app.engine.has_pending_ops())
        });
        if !pending {
            break;
        }
        deadline = APP.with(|a| {
            let mut app = a.borrow_mut();
            app.as_mut().map(|app| app.engine.pump())
        });
        flush();
    }
    match deadline.flatten() {
        Some(at) => {
            at.saturating_duration_since(nsh_core::time::Instant::now())
                .as_secs_f64()
                * 1000.0
        }
        None => -1.0,
    }
}

/// Runs what is due; returns the delay (ms) until it is due again, or -1.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_pump() -> f64 {
    pump()
}

fn send(f: impl FnOnce(&mut Running)) -> f64 {
    APP.with(|a| {
        if let Some(app) = a.borrow_mut().as_mut() {
            f(app);
        }
    });
    pump()
}

/// A display frame (`requestAnimationFrame`, `now` in ms; `drawn` 1), or
/// one the page runs at a deadline while frames stop ([`nsh_deadline`];
/// `drawn` 0, which keeps the real time:
/// [`nsh_core::animation::Graph::tick_frame`]): ticks the native animations
/// and runs JS's frame callbacks. Returns the pump delay.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_frame(now: f64, drawn: u32) -> f64 {
    APP.with(|a| {
        let mut app = a.borrow_mut();
        let Some(app) = app.as_mut() else { return };
        if app.animation.animating() {
            // The animation graph's clock is in seconds.
            app.animation.tick(now / 1000.0, drawn != 0);
            let mut out = Out::new();
            app.animation.outputs(&mut out, false);
            if drawn != 0 {
                app.animation.handoff(now, &mut out);
            }
            queue_submit(out);
            finish_animations(app);
        }
        if std::mem::take(&mut app.js_frame) {
            app.control.frame();
        }
    });
    pump()
}

/// When the native animations next have something to end that the app
/// hears of (an animation's `finished`): a time in ms on [`nsh_frame`]'s
/// clock, given the time `now` on it, or -1 for nothing (none runs, or
/// only ones that loop forever). While animation frames stop (a hidden
/// tab), the page runs an [`nsh_frame`] by then (`Player.keepDeadline`).
#[unsafe(no_mangle)]
pub extern "C" fn nsh_deadline(now: f64) -> f64 {
    let at = APP.with(|a| {
        let app = a.borrow();
        // The animation graph's clock is in seconds.
        app.as_ref()?.animation.deadline(now / 1000.0)
    });
    at.map_or(-1.0, |at| at * 1000.0)
}

/// An event on view `id`, named by its prop (`onPress`), with its payload
/// as JSON (an object or null).
///
/// # Safety
///
/// `name..name + name_len` and `ptr..ptr + len` are memory from
/// [`nsh_alloc`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_event(
    id: u32,
    name: *const u8,
    name_len: usize,
    ptr: *const u8,
    len: usize,
) -> f64 {
    // SAFETY: guaranteed by the caller.
    let name = unsafe { string(name, name_len) };
    let Some(kind) = EventKind::from_prop(&name) else {
        return pump();
    };
    // SAFETY: guaranteed by the caller.
    let json = unsafe { string(ptr, len) };
    let value: serde_json::Value = serde_json::from_str(&json).unwrap_or_default();
    let Some(payload) = event::payload(kind, value) else {
        return pump();
    };
    send(|app| app.control.dispatch_event(id, kind, payload))
}

/// Byte length of a queued `Command::PluginBinary` frame (`0` when absent).
#[unsafe(no_mangle)]
pub extern "C" fn nsh_plugin_binary_len(handle: u32) -> usize {
    PLUGIN_BINARY_OUTBOX.with(|o| o.borrow().2.get(&handle).map_or(0, Vec::len))
}

/// Copies and removes queued `Command::PluginBinary` frame `handle` into `dst`.
///
/// # Safety
///
/// `dst..dst + len` must be writable WASM memory at least as large as the frame.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_take_plugin_binary(handle: u32, dst: *mut u8, len: usize) -> usize {
    let Some(frame) = PLUGIN_BINARY_OUTBOX.with(|o| {
        let mut outbox = o.borrow_mut();
        let frame = outbox.2.remove(&handle);
        if frame.is_some()
            && let Some(pos) = outbox.1.iter().position(|&h| h == handle)
        {
            outbox.1.remove(pos);
        }
        frame
    }) else {
        return 0;
    };
    let n = frame.len().min(len);
    if n > 0 && !dst.is_null() {
        // SAFETY: caller allocated `dst` with at least `len >= n` bytes.
        unsafe { std::ptr::copy_nonoverlapping(frame.as_ptr(), dst, n) };
    }
    n
}

/// Dispatches a JSON message from a `<PluginSurface>` (`SpaceBridge.postMessage`).
///
/// # Safety
///
/// `ptr..ptr + len` is memory from [`nsh_alloc`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_event_plugin_message(id: u32, ptr: *const u8, len: usize) -> f64 {
    // SAFETY: guaranteed by the caller.
    let json = unsafe { string(ptr, len) };
    let Ok(value) = serde_json::from_str::<nsh_core::JsonValue>(&json) else {
        return pump();
    };
    send(|app| {
        app.control
            .dispatch_event(id, EventKind::Message, EventPayload::Json(value))
    })
}

/// Dispatches a raw binary frame from a `<PluginSurface>` (`SpaceBridge.postBinary`).
///
/// # Safety
///
/// `ptr..ptr + len` is memory from [`nsh_alloc`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_event_plugin_binary(id: u32, ptr: *const u8, len: usize) -> f64 {
    // SAFETY: guaranteed by the caller.
    let data = unsafe { bytes(ptr, len) };
    if data.len() > nsh_core::space_bridge::MAX_SPACE_BINARY_BYTES {
        return pump();
    }
    send(|app| {
        app.control
            .dispatch_event(id, EventKind::Binary, EventPayload::Binary(data.to_vec()))
    })
}

/// `onPaste` of input `id`: what the user pasted, as JSON `{ text, files:
/// [{ name, type, size, read }], uris }`, and the bytes of the files read,
/// in order, each in memory of its own taken over ([`owned_files`]: they
/// never cross as JS strings, nor joined); a file with `read: false` is
/// larger than the input's `pasteMaxSize`.
///
/// # Safety
///
/// `ptr..ptr + len` is memory from [`nsh_alloc`]; `files` and `count` are
/// as [`owned_files`] takes them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_paste(
    id: u32,
    ptr: *const u8,
    len: usize,
    files: *const u8,
    count: usize,
) -> f64 {
    // Taken over first: whatever the JSON says, every file is freed.
    // SAFETY: guaranteed by the caller.
    let mut read = unsafe { owned_files(files, count) }.into_iter();
    // SAFETY: guaranteed by the caller.
    let json = unsafe { string(ptr, len) };
    let value: serde_json::Value = serde_json::from_str(&json).unwrap_or_default();
    let text = |v: &serde_json::Value, k: &str| {
        v.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_owned()
    };
    let mut paste = nsh_core::PasteEvent::new(text(&value, "text"));
    paste.html = text(&value, "html");
    for file in value
        .get("files")
        .and_then(|f| f.as_array())
        .into_iter()
        .flatten()
    {
        let size = file.get("size").and_then(|s| s.as_u64()).unwrap_or(0);
        // Not read: larger than the input's `pasteMaxSize`.
        if file.get("read").and_then(|r| r.as_bool()) == Some(false) {
            paste.too_large.push(nsh_core::PastedFile::too_large(
                text(file, "name"),
                text(file, "type"),
                size,
            ));
            continue;
        }
        let Some(data) = read.next() else {
            break;
        };
        paste.files.push(nsh_core::PastedFile::new(
            text(file, "name"),
            text(file, "type"),
            data,
        ));
    }
    paste.uris = value
        .get("uris")
        .and_then(|u| u.as_array())
        .into_iter()
        .flatten()
        .filter_map(|u| u.as_str().map(str::to_owned))
        .collect();
    send(|app| {
        app.control
            .dispatch_event(id, EventKind::Paste, EventPayload::Paste(Box::new(paste)))
    })
}

/// A file or web-link drag over view `id` (`kind` 0: `onFileDragEnter`, 1:
/// `onFileDrop`): JSON `{ mimeTypes, x, y, files: [{ name, type, size,
/// read, lastModified }], links?, entered? }`, and the read files' bytes, in
/// order, each in memory of its own taken over ([`owned_files`]).
/// The Web hands over contents and web links, never local paths: `uris` stays
/// empty.
///
/// # Safety
///
/// `ptr..ptr + len` is memory from [`nsh_alloc`]; `files` and `count` are
/// as [`owned_files`] takes them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_file_drop(
    id: u32,
    kind: u32,
    ptr: *const u8,
    len: usize,
    files: *const u8,
    count: usize,
) -> f64 {
    // Taken over first: whatever the JSON says, every file is freed.
    // SAFETY: guaranteed by the caller.
    let read = unsafe { owned_files(files, count) };
    // SAFETY: guaranteed by the caller.
    let json = unsafe { string(ptr, len) };
    let value: serde_json::Value = serde_json::from_str(&json).unwrap_or_default();
    let Some((kind, payload)) = event::file_drop(kind == 0, &value, read) else {
        return pump();
    };
    send(|app| app.control.dispatch_event(id, kind, payload))
}

thread_local! {
    /// The files of the pick `nsh.js` is answering ([`nsh_picked_file`]).
    static PICKED: RefCell<Vec<nsh_core::picker::PickedFile>> = const { RefCell::new(Vec::new()) };
}

/// A file picked for the pick `nsh.js` is answering (`Picker.pickImages`,
/// `Picker.pickFiles`): its name, its type, its bytes (taken over,
/// [`owned`]), its size in pixels (0: unknown) and when it was last changed
/// (ms since the Unix epoch). [`nsh_picked`] sends them.
///
/// # Safety
///
/// The name and type are memory from [`nsh_alloc`]; `ptr` and `len` are
/// as [`owned`] takes them.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn nsh_picked_file(
    name: *const u8,
    name_len: usize,
    mime: *const u8,
    mime_len: usize,
    ptr: *mut u8,
    len: usize,
    width: u32,
    height: u32,
    last_modified: f64,
) {
    // SAFETY: guaranteed by the caller.
    let (name, mime, data) = unsafe {
        (
            string(name, name_len),
            string(mime, mime_len),
            owned(ptr, len),
        )
    };
    let mut file = nsh_core::picker::PickedFile::new(name, mime, nsh_core::ImageData::new(data));
    if width > 0 && height > 0 {
        file.size = size(DevicePixels(width as i32), DevicePixels(height as i32));
    }
    if last_modified.is_finite() && last_modified >= 0.0 {
        file.last_modified =
            Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(last_modified as u64));
    }
    PICKED.with_borrow_mut(|files| files.push(file));
}

/// A file picked for the pick `nsh.js` is answering (`Picker.pickFiles`)
/// that is larger than the pick reads: its name, its type, its size in
/// bytes and when it was last changed (ms since the Unix epoch), without its
/// bytes. [`nsh_picked`] sends it with the others.
///
/// # Safety
///
/// The two ranges are memory from [`nsh_alloc`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_picked_too_large(
    name: *const u8,
    name_len: usize,
    mime: *const u8,
    mime_len: usize,
    len: f64,
    last_modified: f64,
) {
    // SAFETY: guaranteed by the caller.
    let (name, mime) = unsafe { (string(name, name_len), string(mime, mime_len)) };
    // A `File.size`: a whole number of bytes (`as` saturates).
    let mut file = nsh_core::picker::PickedFile::too_large(name, mime, len.max(0.0) as u64);
    if last_modified.is_finite() && last_modified >= 0.0 {
        file.last_modified =
            Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(last_modified as u64));
    }
    PICKED.with_borrow_mut(|files| files.push(file));
}

/// Answers pick `request` with the files [`nsh_picked_file`] and
/// [`nsh_picked_too_large`] gave (none: cancelled).
#[unsafe(no_mangle)]
pub extern "C" fn nsh_picked(request: u32) -> f64 {
    let files = PICKED.with_borrow_mut(std::mem::take);
    send(|app| {
        app.control.dispatch_event(
            ROOT_ID,
            EventKind::Pick,
            EventPayload::Picked { id: request, files },
        )
    })
}

/// The status of an offscreen canvas render's answer ([`nsh_canvas_image`];
/// `nsh.js` `CANVAS_IMAGE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
enum CanvasImageStatus {
    /// The render failed; the bytes are why (UTF-8).
    Failed = 0,
    /// The bytes are the encoded image.
    Ok = 1,
    /// The size is over the browser's canvas limit; the bytes are why
    /// (UTF-8): the app gets `ERR_NSH_QUOTA_EXCEEDED`.
    TooLarge = 2,
}

impl CanvasImageStatus {
    fn from_raw(status: u32) -> Self {
        match status {
            1 => Self::Ok,
            2 => Self::TooLarge,
            _ => Self::Failed,
        }
    }
}

/// Answers offscreen canvas render `request` ([`nsh_core::Command::RenderCanvas`],
/// `nsh.js` `renderCanvas`): `status` is a [`CanvasImageStatus`] (1 the
/// encoded image's bytes; 2 too large for the browser's canvases and 0 any
/// other failure, each with why, UTF-8).
///
/// # Safety
///
/// `ptr..ptr + len` is memory from [`nsh_alloc`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_canvas_image(
    request: u32,
    status: u32,
    ptr: *const u8,
    len: usize,
) -> f64 {
    // SAFETY: guaranteed by the caller.
    let data = unsafe { bytes(ptr, len) };
    let message = || String::from_utf8_lossy(data).into_owned();
    let result = match CanvasImageStatus::from_raw(status) {
        CanvasImageStatus::Ok => Ok(data.to_vec()),
        CanvasImageStatus::TooLarge => Err(RenderFailure::TooLarge(message())),
        CanvasImageStatus::Failed => Err(RenderFailure::Failed(message())),
    };
    send(|app| {
        app.control.dispatch_event(
            ROOT_ID,
            EventKind::CanvasImage,
            EventPayload::CanvasImage {
                id: request,
                result,
            },
        )
    })
}

/// Touches, as JSON `{ phase, time, points: [{ id, target, path, pageX,
/// pageY, x, y, changed, pointerType, pressure, tiltX, tiltY, eraser, barrel, coalesced: [{
/// pageX, pageY, pressure, tiltX, tiltY, time }] }] }` (`phase`: 0 start, 1 move, 2 end, 3
/// cancel).
///
/// # Safety
///
/// `ptr..ptr + len` is memory from [`nsh_alloc`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_touch(ptr: *const u8, len: usize) -> f64 {
    // SAFETY: guaranteed by the caller.
    let json = unsafe { string(ptr, len) };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&json) else {
        return pump();
    };
    let f = |v: &serde_json::Value, k: &str| v.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0);
    let phase = match f(&value, "phase") as u32 {
        0 => nsh_core::TouchPhase::Start,
        1 => nsh_core::TouchPhase::Move,
        2 => nsh_core::TouchPhase::End,
        _ => nsh_core::TouchPhase::Cancel,
    };
    let points = value
        .get("points")
        .and_then(|p| p.as_array())
        .map(|points| {
            points
                .iter()
                .map(|p| {
                    let mut touch = nsh_core::TouchPoint {
                        id: f(p, "id") as u32,
                        target: f(p, "target") as u32,
                        path: p
                            .get("path")
                            .and_then(|p| p.as_array())
                            .map(|a| {
                                a.iter()
                                    .filter_map(|v| v.as_u64())
                                    .map(|v| v as u32)
                                    .collect()
                            })
                            .unwrap_or_default(),
                        page: point(Points(f(p, "pageX") as f32), Points(f(p, "pageY") as f32)),
                        location: point(Points(f(p, "x") as f32), Points(f(p, "y") as f32)),
                        changed: p.get("changed").and_then(|v| v.as_bool()).unwrap_or(true),
                        pointer_type: p
                            .get("pointerType")
                            .and_then(|v| v.as_str())
                            .and_then(nsh_core::PointerType::from_name)
                            .unwrap_or(nsh_core::PointerType::Touch),
                        pressure: p.get("pressure").and_then(|v| v.as_f64()).map_or_else(
                            || {
                                nsh_core::TouchPoint::default_pressure(
                                    phase,
                                    p.get("changed").and_then(|v| v.as_bool()).unwrap_or(true),
                                )
                            },
                            |v| v.clamp(0.0, 1.0) as f32,
                        ),
                        tilt_x: f(p, "tiltX") as f32,
                        tilt_y: f(p, "tiltY") as f32,
                        coalesced: Vec::new(),
                        eraser: p.get("eraser").and_then(|v| v.as_bool()).unwrap_or(false),
                        barrel: p.get("barrel").and_then(|v| v.as_bool()).unwrap_or(false),
                    };
                    for c in p
                        .get("coalesced")
                        .and_then(|c| c.as_array())
                        .into_iter()
                        .flatten()
                    {
                        touch.push_coalesced(
                            point(Points(f(c, "pageX") as f32), Points(f(c, "pageY") as f32)),
                            c.get("pressure")
                                .and_then(|v| v.as_f64())
                                .map_or(touch.pressure, |v| v.clamp(0.0, 1.0) as f32),
                            f(c, "tiltX") as f32,
                            f(c, "tiltY") as f32,
                            f(c, "time"),
                        );
                    }
                    touch
                })
                .collect()
        })
        .unwrap_or_default();
    let event = nsh_core::TouchEvent {
        phase,
        timestamp: f(&value, "time"),
        points,
        modifiers: {
            let m = value.get("modifiers");
            let on = |k: &str| {
                m.and_then(|m| m.get(k))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
            };
            Modifiers {
                ctrl: on("control"),
                alt: on("alt"),
                shift: on("shift"),
                cmd: on("platform"),
                alt_graph: false,
            }
        },
        activated: value
            .get("activated")
            .and_then(|v| v.as_u64())
            .map(|v| v as nsh_core::NodeId),
    };
    send(|app| {
        app.control.dispatch_event(
            ROOT_ID,
            EventKind::Touch,
            EventPayload::Touch(Box::new(event)),
        )
    })
}

/// The key [`nsh_key`] gets: a printable ASCII character's code (as
/// typed without Shift on the US layout), or one of these past 255.
fn key_of(code: u32) -> Option<Key> {
    Some(match code {
        0x20..=0x7e => Key::Char((code as u8 as char).to_ascii_lowercase()),
        256 => Key::Enter,
        257 => Key::Escape,
        258 => Key::Tab,
        259 => Key::Backspace,
        260 => Key::Delete,
        261 => Key::Insert,
        262 => Key::Up,
        263 => Key::Down,
        264 => Key::Left,
        265 => Key::Right,
        266 => Key::Home,
        267 => Key::End,
        268 => Key::PageUp,
        269 => Key::PageDown,
        // F1 to F24.
        513..=536 => Key::F((code - 512) as u8),
        _ => return None,
    })
}

/// Matches a key against the app's shortcuts (`nsh/keymap`) on the spot,
/// while the browser's key event is handled: `key` as [`key_of`] takes
/// it, `modifiers` bits 1 Ctrl, 2 Alt, 4 Shift, 8 Meta (Command, the
/// Windows key), `focus` bits 1 when a text field has the focus and 2 when
/// a control that Return and Space press has it (they then fire only the
/// focus' own bindings, [`Keymap::find_at`](nsh_core::keymap::Keymap::find_at)),
/// `repeat` for an auto-repeat. Returns the binding that fires, -1 for none (the key
/// goes on), -2 for a held key's repeat (consumed, nothing fires) or
/// `-3 - id` for binding `id` passing the key through (it fires, then the
/// key goes on). JS reports a firing binding with [`nsh_key_command`].
///
/// `f64` keeps every `u32` binding ID positive in JS, including Rust
/// shortcuts (`1 << 31` and up) and overlay Escape (`u32::MAX`), while
/// leaving the negative sentinels distinct.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_key(key: u32, modifiers: u32, focus: u32, repeat: u32) -> f64 {
    let Some(key) = key_of(key) else { return -1.0 };
    let keystroke = Keystroke {
        modifiers: Modifiers {
            ctrl: modifiers & 1 != 0,
            alt: modifiers & 2 != 0,
            shift: modifiers & 4 != 0,
            cmd: modifiers & 8 != 0,
            alt_graph: false,
        },
        key,
    };
    let found = KEYMAP.with(|k| {
        k.borrow().as_ref().map_or(KeyMatch::None, |k| {
            k.find_at(
                nsh_core::ROOT_ID,
                keystroke,
                focus & 1 != 0,
                focus & 2 != 0,
                repeat != 0,
            )
        })
    });
    match found {
        KeyMatch::None => -1.0,
        KeyMatch::Held => -2.0,
        KeyMatch::Fire(id) => id as f64,
        KeyMatch::Notify(id) => -3.0 - id as f64,
    }
}

/// Binding `id` of the app's shortcuts fired ([`nsh_key`]): the root's
/// `onKeyCommand`.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_key_command(id: u32) -> f64 {
    send(|app| {
        app.control.dispatch_event(
            ROOT_ID,
            EventKind::KeyCommand,
            EventPayload::Value(PayloadValue::Number(id as f64)),
        )
    })
}

/// [`nsh_key_typed`]'s answer from `keymap`: the binding of typed
/// characters `text` fires, -1 for none, -2 for a held key's repeat.
fn typed_match(
    keymap: &Keymap,
    text: &str,
    modifiers: u32,
    focus: u32,
    repeat: bool,
    apple: bool,
) -> f64 {
    let mut key_focus = nsh_core::keymap::KeyFocus::default();
    key_focus.editing = focus & 1 != 0;
    key_focus.control = focus & 2 != 0;
    let found = keymap.find_typed(
        nsh_core::ROOT_ID,
        text,
        key_modifiers(modifiers),
        key_focus,
        repeat,
        apple,
    );
    match found {
        KeyMatch::Fire(id) => id as f64,
        KeyMatch::Held => -2.0,
        KeyMatch::None | KeyMatch::Notify(_) => -1.0,
    }
}

/// Whether the app's shortcuts take typed characters (a list's typeahead,
/// [`Keymap::takes_typed`]): 1 when they do, so JS asks [`nsh_key_typed`]
/// about a printable key no binding took.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_key_takes_typed() -> u32 {
    KEYMAP.with(|k| k.borrow().as_ref().is_some_and(|k| k.takes_typed())) as u32
}

/// Matches the text a key no binding took types (`KeyboardEvent.key` of a
/// printable key, in its case and layout; never while an input method
/// composes) against the app's bindings of typed characters
/// ([`Keymap::find_typed`]): `modifiers` bits 1 Ctrl, 2 Alt, 4 Shift, 8
/// Meta, 16 AltGraph, `focus` as [`nsh_key`]'s, `apple` for an Apple
/// keyboard (Option types characters). Returns the binding that fires, -1
/// for none (the key goes on) or -2 for a held key's repeat (consumed).
/// JS reports a firing one with [`nsh_key_typed_command`].
///
/// # Safety
///
/// `text..text + text_len` is memory from [`nsh_alloc`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_key_typed(
    text: *const u8,
    text_len: usize,
    modifiers: u32,
    focus: u32,
    repeat: u32,
    apple: u32,
) -> f64 {
    // SAFETY: guaranteed by the caller.
    let text = unsafe { string(text, text_len) };
    KEYMAP.with(|k| {
        k.borrow().as_ref().map_or(-1.0, |k| {
            typed_match(k, &text, modifiers, focus, repeat != 0, apple != 0)
        })
    })
}

/// Binding `id` of typed characters took `text` ([`nsh_key_typed`]): the
/// root's `onKeyCommand`, with the id and the text
/// ([`nsh_core::keymap::typed_payload`]).
///
/// # Safety
///
/// `text..text + text_len` is memory from [`nsh_alloc`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_key_typed_command(id: u32, text: *const u8, text_len: usize) -> f64 {
    // SAFETY: guaranteed by the caller.
    let text = unsafe { string(text, text_len) };
    send(|app| {
        app.control.dispatch_event(
            ROOT_ID,
            EventKind::KeyCommand,
            nsh_core::keymap::typed_payload(id, &text),
        )
    })
}

/// A key transition the browser reported on view `id` (`down`: a press, not
/// a release): its canonical shortcut key [`key_of`] takes from
/// `stroke` (the page's `keyCode`; all ones for none) for matching
/// `captureKeys`, the raw logical key `KeyboardEvent.key` names (`"A"`,
/// `"é"`, `"ArrowLeft"`), and the DOM's own `KeyboardEvent.code` (`"KeyA"`,
/// `"ArrowLeft"`, `"NumpadEnter"`; empty when the page names none), with
/// `modifiers` bits 1 Ctrl, 2 Alt, 4 Shift, 8 Meta, 16 AltGraph, `repeat` for an
/// auto-repeat and `time`, the event's `timeStamp` (milliseconds since the
/// page's time origin, the clock of the touches' time).
///
/// The core builds the event, decides from the mounted `captureKeys` rules
/// of `id` and its enabled ancestors whether the policy took this
/// transition (`default_prevented`; then no browser default follows), and
/// routes the one event to the view and its ancestors. The capture stroke
/// is the canonical shortcut one, so a named key (End) or a layout's own
/// character (AZERTY `z`) matches by what the page reports, never by the
/// DOM code's US character; `code` itself is reported as the page gave it,
/// never inferred from `key`.
/// Returns the pump delay, as every entry into the engine does;
/// [`nsh_key_captured`] answers whether the mounted policy took the key
/// (`nsh.js` then prevents the browser's default).
///
/// # Safety
///
/// `key..key + key_len` and `code..code + code_len` are memory from
/// [`nsh_alloc`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsh_key_event(
    id: u32,
    down: u32,
    stroke: u32,
    key: *const u8,
    key_len: usize,
    code: *const u8,
    code_len: usize,
    modifiers: u32,
    repeat: u32,
    time: f64,
) -> f64 {
    // SAFETY: guaranteed by the caller.
    let key = unsafe { string(key, key_len) };
    // SAFETY: guaranteed by the caller.
    let code = unsafe { string(code, code_len) };
    let modifiers = key_modifiers(modifiers);
    // The capture stroke is the canonical shortcut key: AltGraph is not a
    // part of it, as on the native backends.
    let stroke = key_of(stroke).map(|key| Keystroke {
        key,
        modifiers: Modifiers {
            alt_graph: false,
            ..modifiers
        },
    });
    let event = event::key_event(key, code, modifiers, repeat != 0, time);
    let kind = if down != 0 {
        EventKind::KeyDown
    } else {
        EventKind::KeyUp
    };
    let mut captured = false;
    let delay = send(|app| {
        captured = app
            .engine
            .key_event(id, kind, EventPayload::Key(event), stroke)
    });
    KEY_CAPTURED.with(|c| c.set(captured));
    delay
}

thread_local! {
    /// The capture answer of the last [`nsh_key_event`], read by
    /// [`nsh_key_captured`].
    static KEY_CAPTURED: Cell<bool> = const { Cell::new(false) };
}

/// Whether [`nsh_key_event`]'s last transition was captured by the mounted
/// `captureKeys` policy: 1 when it was (the browser's default must not
/// run), 0 when it was not.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_key_captured() -> f64 {
    KEY_CAPTURED.with(|c| c.get()) as u8 as f64
}

/// Whether view `id` or an enabled logical ancestor of it (an overlay's
/// content included, whatever its DOM ancestry) hears raw key transitions
/// or mounts a `captureKeys` rule, from the core's own tree: 1 when it does,
/// 0 when nothing there needs a [`nsh_key_event`]. No allocation, and no
/// event is built for a view nothing listens to.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_key_interest(id: u32) -> f64 {
    APP.with(|a| {
        a.try_borrow()
            .ok()
            .and_then(|app| app.as_ref().map(|app| app.engine.key_interest(id)))
            .unwrap_or(false) as u8 as f64
    })
}

/// A scroll view's offset changed (`applied`: the scrolls the core asked
/// for that were applied before it).
#[unsafe(no_mangle)]
pub extern "C" fn nsh_scroll(id: u32, x: f32, y: f32, applied: u32) -> f64 {
    send(|app| {
        if app.animation.scrolled(id, x, y) {
            let mut out = Out::new();
            app.animation.outputs(&mut out, false);
            queue_submit(out);
        }
        app.control.scroll(id, point(px(x), px(y)), applied);
    })
}

/// The user moved scroll view `id` with a scroll key, which the page
/// animates (`EngineControl::key_scrolled`; a list follows its end from
/// End on). `kind` is the key's move, as `scrollKey` of `web/nsh.js`
/// numbers it: 0 by `amount` points along the view's axis, 1 by `amount`
/// viewports, 2 to the start, 3 to the end.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_key_scroll(id: u32, kind: u32, amount: f32) -> f64 {
    use nsh_core::scroll::KeyMove;
    let key_move = match kind {
        0 => KeyMove::Points(px(amount)),
        1 => KeyMove::Pages(amount),
        2 => KeyMove::Start,
        3 => KeyMove::End,
        // A move this runtime does not know: nothing to tell the core.
        _ => return pump(),
    };
    send(|app| app.control.key_scrolled(id, key_move))
}

/// The text of multiline input `id` scrolled to `y`, or its height
/// (`content`) or its viewport's changed, while a built-in bar takes the
/// place of its indicator.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_input_scroll(
    id: u32,
    y: f32,
    width: f32,
    content: f32,
    viewport: f32,
) -> f64 {
    send(|app| {
        app.control.input_scroll(
            id,
            point(px(0.0), px(y)),
            size(px(width), px(content.max(viewport))),
            size(px(width), px(viewport)),
        );
    })
}

/// Vertical scroll view `id` is pulled `distance` past its top: its pull
/// value (`pullValue`) follows.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_pull(id: u32, distance: f32) -> f64 {
    send(|app| {
        if app.animation.pulled(id, distance) {
            let mut out = Out::new();
            app.animation.outputs(&mut out, false);
            queue_submit(out);
        }
    })
}

/// Scroll view `id` came to rest (`onScrollEnd`, sent or not): the snapping
/// animated values that follow it settle.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_scroll_ended(id: u32) -> f64 {
    send(|app| app.animation.scroll_ended(id))
}

/// Registered native component `id` sized itself (`ctx.setSize` in
/// `nsh.js`): the size its style leaves open.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_component_size(id: u32, width: f32, height: f32) -> f64 {
    send(|app| {
        app.control
            .set_component_size(id, Size::new(Points(width), Points(height)))
    })
}

/// The user zoomed zoomable scroll view `id` to `scale` (reported before
/// the offset it scrolled to).
#[unsafe(no_mangle)]
pub extern "C" fn nsh_zoom(id: u32, scale: f32) -> f64 {
    send(|app| app.control.zoom(id, scale))
}

/// A drag on a view with native pan values (`phase`: 0 start, 1 move, 2
/// end, 3 cancelled), translated `(tx, ty)` since it began at `(ox, oy)`
/// in the root, at velocity `(vx, vy)` points per second.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn nsh_pan(
    id: u32,
    phase: u32,
    tx: f32,
    ty: f32,
    vx: f32,
    vy: f32,
    ox: f32,
    oy: f32,
) -> f64 {
    send(|app| {
        match phase {
            0 => app.animation.pan_began(id),
            _ => app.animation.pan_moved(id, tx, ty),
        }
        let mut out = Out::new();
        app.animation.outputs(&mut out, false);
        queue_submit(out);
        let (value_x, value_y) = app.animation.pan_values(id);
        let origin = point(Points(ox), Points(oy));
        let payload = if phase == 3 {
            EventPayload::PanCancelled {
                origin,
                translation: point(Points(tx), Points(ty)),
                velocity_x: vx,
                velocity_y: vy,
                value_x: value_x.map(Points),
                value_y: value_y.map(Points),
            }
        } else {
            EventPayload::Pan {
                origin,
                translation: point(Points(tx), Points(ty)),
                velocity_x: vx,
                velocity_y: vy,
                value_x: value_x.map(Points),
                value_y: value_y.map(Points),
            }
        };
        match phase {
            0 => app.control.dispatch_event(id, EventKind::PanStart, payload),
            2 | 3 => app.control.dispatch_event(id, EventKind::PanEnd, payload),
            _ => {}
        }
    })
}

/// A pinch (`rotation` 0; `amount`: the scale since it began) or rotation
/// (1; degrees) on a view with animated values (`phase`: 0 start, 1 move, 2
/// end).
#[unsafe(no_mangle)]
pub extern "C" fn nsh_transform_gesture(id: u32, rotation: u32, phase: u32, amount: f32) -> f64 {
    let rotation = rotation != 0;
    send(|app| {
        match phase {
            0 => app.animation.transform_began(id, rotation),
            _ => app.animation.transform_moved(id, rotation, amount),
        }
        let mut out = Out::new();
        app.animation.outputs(&mut out, false);
        queue_submit(out);
        let key = if rotation { "rotation" } else { "scale" };
        let payload = EventPayload::Map(vec![
            (key, PayloadValue::Number(amount as f64)),
            ("velocity", PayloadValue::Number(0.0)),
        ]);
        let kind = match (rotation, phase) {
            (false, 0) => Some(EventKind::PinchStart),
            (false, 2) => Some(EventKind::PinchEnd),
            (true, 0) => Some(EventKind::RotationStart),
            (true, 2) => Some(EventKind::RotationEnd),
            _ => None,
        };
        if let Some(kind) = kind {
            app.control.dispatch_event(id, kind, payload);
        }
    })
}

/// `overlays: "viewport"`: the root view's anchored overlays are drawn
/// over the window, which is at `x`, `y` (the root's top left at 0, 0) and
/// `width` × `height` less its safe area; they are placed within it. A
/// negative `width` keeps them to the root view.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_overlay_area(x: f32, y: f32, width: f32, height: f32) -> f64 {
    send(|app| {
        let area = (width >= 0.0).then(|| {
            nsh_core::geometry::bounds(
                nsh_core::geometry::point(Points(x), Points(y)),
                Size::new(Points(width), Points(height.max(0.0))),
            )
        });
        app.control.set_overlay_area(area);
    })
}

/// `overlays: "viewport"`: a press on the page around the player, at
/// `x`, `y` in the root view's coordinates, while anchored overlays are
/// drawn over it: the ones watching presses hear `onPressOutside`.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_press_outside(x: f32, y: f32) -> f64 {
    send(|app| {
        app.control
            .press_beyond_root(nsh_core::geometry::point(Points(x), Points(y)))
    })
}

/// The platform presents root `id` (a screen or modal) at `width` ×
/// `height`, with insets covered by system UI.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_root_size(
    id: u32,
    width: f32,
    height: f32,
    top: f32,
    right: f32,
    bottom: f32,
    left: f32,
) -> f64 {
    send(|app| {
        let insets = nsh_core::EdgeInsets {
            top: Points(top),
            right: Points(right),
            bottom: Points(bottom),
            left: Points(left),
        };
        app.control
            .set_root_size(id, Size::new(Points(width), Points(height)), insets);
        let n = |v: f32| PayloadValue::Number(v as f64);
        app.control.dispatch_event(
            id,
            EventKind::Insets,
            EventPayload::Map(vec![
                ("top", n(top)),
                ("right", n(right)),
                ("bottom", n(bottom)),
                ("left", n(left)),
            ]),
        );
    })
}

/// The user is leaving the page (`beforeunload`) while the app listens to
/// quit requests: the request goes to the app's listeners, Rust's and JS's,
/// and what they do in turn reaches the page before this returns, as the
/// desktops' quit key does. A `quit()` among it is the app's answer: the
/// page may leave without asking (`nsh.js` `deliverQuitRequest`); the quit
/// listeners start once it is really gone (`nsh_quit`). Returns the pump
/// delay.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_quit_request() -> f64 {
    send(|app| {
        app.control.dispatch_event(
            nsh_core::ROOT_ID,
            EventKind::Window,
            EventPayload::Window(Box::new(nsh_core::desktop::WindowEvent::QuitRequest)),
        )
    })
}

/// The page is being discarded (`pagehide` that does not keep it in the
/// back / forward cache): the app ends, so its quit listeners
/// (`Application.on("quit")`, `on_app_quit`) start, once, while the page is
/// still there. Returns the pump delay.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_quit() -> f64 {
    APP.with(|a| {
        if let Some(app) = a.borrow_mut().as_mut() {
            app.engine.start_quit();
        }
    });
    // Their async work goes on in the pumps the page still runs.
    pump()
}

/// The interaction states of view `id` (`active:`, `hover:`, `focus:`
/// classes).
#[unsafe(no_mangle)]
pub extern "C" fn nsh_states(id: u32, states: u32) -> f64 {
    send(|app| app.control.set_states(id, states as u16))
}

/// The user gave the page input with a pointer (`modality` 1: a mouse
/// button, a pen or a finger going down) or the keyboard (0: a key that
/// is not a modifier alone nor a shortcut, `Modifiers::holds_shortcut`),
/// before it acts: `focus-visible:` follows it.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_input_modality(modality: u32) -> f64 {
    let modality = if modality == 1 {
        nsh_core::platform::InputModality::Pointer
    } else {
        nsh_core::platform::InputModality::Keyboard
    };
    send(|app| app.control.set_input_modality(modality))
}

/// The surface was resized (points).
#[unsafe(no_mangle)]
pub extern "C" fn nsh_resize(width: f32, height: f32) -> f64 {
    send(|app| {
        app.environment.window =
            nsh_core::Size::new(nsh_core::Points(width), nsh_core::Points(height));
        app.control.resize(Size::new(Points(width), Points(height)));
        app.control.set_environment(app.environment);
    })
}

/// Fonts registered with `register_font` finished loading (`FontFace`
/// loads asynchronously): text measured with a fallback font before is
/// measured again.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_fonts_loaded() -> f64 {
    send(|app| {
        app.text.clear_caches();
        app.control.fonts_changed();
    })
}

/// The page switched between light and dark.
#[unsafe(no_mangle)]
pub extern "C" fn nsh_set_dark(dark: u32) -> f64 {
    send(|app| {
        app.environment.color_scheme = if dark != 0 {
            ColorScheme::Dark
        } else {
            ColorScheme::Light
        };
        app.control.set_environment(app.environment);
    })
}

// The TSX runtime exports its own `nsh_part_*` gates (`base_parts!`).
#[cfg(all(feature = "rust-parts", feature = "base-full"))]
compile_error!("`rust-parts` is for a Rust app's runtime, without `base-full`");

#[cfg(test)]
mod typed_key_tests {
    use nsh_core::keymap::{KeyBinding, Keymap, Keystroke, When};

    use super::typed_match;

    #[test]
    fn a_printable_key_goes_to_the_bindings_of_typed_characters() {
        let any = Keystroke::parse_with("a", false).unwrap();
        let table =
            Keymap::new(vec![]).with_typed(vec![KeyBinding::new(9, any, When::NotEditing, false)]);
        // Shift's capital and another layout's letters, in their case.
        assert_eq!(typed_match(&table, "A", 4, 0, false, false), 9.0);
        assert_eq!(typed_match(&table, "é", 0, 0, false, false), 9.0);
        assert_eq!(typed_match(&table, "ж", 0, 0, false, false), 9.0);
        // AltGr's Ctrl+Alt types; Ctrl+Alt alone does not.
        assert_eq!(typed_match(&table, "@", 1 | 2 | 16, 0, false, false), 9.0);
        assert_eq!(typed_match(&table, "@", 1 | 2, 0, false, false), -1.0);
        // Option types on an Apple keyboard.
        assert_eq!(typed_match(&table, "ø", 2, 0, false, true), 9.0);
        // Not while a field edits, nor a held key's repeat.
        assert_eq!(typed_match(&table, "a", 0, 1, false, false), -1.0);
        assert_eq!(typed_match(&table, "a", 0, 0, true, false), -2.0);
    }
}

#[cfg(test)]
mod app_part_tests {
    use super::app_part_data;

    #[test]
    fn a_name_two_of_the_app_s_sets_register_loads_both_parts() {
        let parts = [
            ("Notes", "nsh_ui_set_app_ui__Notes"),
            ("Editor", "nsh_ui_set_app_ui__Editor"),
            ("Notes", "nsh_ui_set_app_extra__Notes"),
        ];
        assert_eq!(
            app_part_data(&parts, "Notes").collect::<Vec<_>>(),
            ["ui_set:app_ui__Notes", "ui_set:app_extra__Notes"]
        );
        assert_eq!(
            app_part_data(&parts, "Editor").collect::<Vec<_>>(),
            ["ui_set:app_ui__Editor"]
        );
        assert_eq!(app_part_data(&parts, "Chart").count(), 0);
    }
}
