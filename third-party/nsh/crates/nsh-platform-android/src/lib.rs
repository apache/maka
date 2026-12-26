//! Android backend for nsh.
//!
//! Built as `libnsh.so`, loaded by the Java runtime in `java/com/longbridge/nsh`. The
//! split mirrors the Apple backend:
//!
//! - The engine thread runs JS and layout. Text is typeset there with
//!   `StaticLayout` (through JNI), and every commit is encoded into one
//!   `byte[]` (+ an object array for strings and layouts) that a single JNI
//!   call hands to the UI thread, where `Mounter.java` applies it.
//! - Native animations (nsh-core's `animation` graph) run on the UI thread in Rust:
//!   `Choreographer` ticks call in, and changed values come back as a
//!   compact array.
//! - Selections across the texts of a selectable view use nsh-core's model
//!   on the UI thread too (`selectable_view.rs`, `SelectableView.java`).
//!
//! On non-Android targets this crate is empty.

#![cfg(target_os = "android")]

pub mod activity;
#[cfg(feature = "dev")]
mod agent;
mod animation;
mod component;
mod context;
#[cfg(feature = "dev")]
mod dev;
mod encode;
mod fps;
mod gpu;
mod host;
mod image_cache;
mod java;
mod keymap;
mod logger;
mod net;
pub mod notifications;
#[cfg(feature = "js")]
mod package;
pub mod permissions;
pub mod picker;
mod pixels;
mod plugin_surface;
mod presenting;
pub mod proxy;
pub mod receiver;
mod selectable_view;
mod shader;
mod svg;
mod text;
#[cfg(feature = "updater")]
mod updater;
mod view;
#[cfg(feature = "shader")]
mod vulkan_guard;
mod words;

use std::ffi::c_void;

pub use component::{ComponentContext, ComponentFactory, Components, NativeComponent};
pub use host::{run_root, set_runtime};
/// What [`ui_sets!`] gives.
pub use nsh_core::FocusDirection;
pub use nsh_core::element::Registry;
/// What [`SurfaceOptions`] and [`AppView`] take.
pub use nsh_core::image::AssetBase;
/// What [`root!`] gives.
pub use nsh_engine::Root;
pub use nsh_engine::{
    Bundle, ByteSize, CacheLocation, CacheOptions, CachePolicy, Capabilities, HostChannel, Limits,
    Locale,
};
pub use presenting::{native_view, presenting_activity};
pub use view::{AppView, SurfaceOptions};

/// The UI sets apps import ([`set_ui_sets`]; by default `nsh/base`).
static UI_SETS: std::sync::RwLock<Option<Vec<nsh_core::element::Registry>>> =
    std::sync::RwLock::new(None);

/// Sets the UI sets the engines started from now on serve: `nsh/base`
/// and an app's own Rust components (`nsh.json` `"rust"`), which a host
/// built for the app passes before it starts.
pub fn set_ui_sets(sets: Vec<nsh_core::element::Registry>) {
    *UI_SETS.write().unwrap_or_else(|e| e.into_inner()) = Some(sets);
}

/// The sets [`init_logger`] built, for the first engine: the app's code runs
/// no more often than engines ask for it.
static FIRST_SETS: std::sync::Mutex<Option<Vec<nsh_core::element::Registry>>> =
    std::sync::Mutex::new(None);

/// Installs NSH's logger as the first view is made, after the app's code had
/// the chance to install its own ([`logger`]).
pub(crate) fn init_logger() {
    if logger::ready() {
        return;
    }
    let sets = ui_sets();
    *FIRST_SETS.lock().unwrap_or_else(|e| e.into_inner()) = Some(sets);
}

/// The UI sets engines serve: [`set_ui_sets`]'s, else those of an app
/// library built with [`ui_sets!`], else [`fallback_sets`].
fn ui_sets() -> Vec<nsh_core::element::Registry> {
    let first = FIRST_SETS.lock().unwrap_or_else(|e| e.into_inner()).take();
    let sets = make_ui_sets(first);
    logger::init();
    sets
}

/// [`ui_sets`], with the ones built already (`first`) in place of building
/// the app library's.
fn make_ui_sets(
    first: Option<Vec<nsh_core::element::Registry>>,
) -> Vec<nsh_core::element::Registry> {
    if let Some(sets) = UI_SETS.read().unwrap_or_else(|e| e.into_inner()).clone() {
        return sets;
    }
    if let Some(sets) = first {
        return sets;
    }
    // SAFETY: looks up a symbol of the loaded libraries; [`ui_sets!`]
    // defines it with this signature, in a library built with this crate.
    let app = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"nsh_app_ui_sets".as_ptr()) };
    if !app.is_null() {
        // SAFETY: as above.
        let sets: fn() -> Vec<nsh_core::element::Registry> = unsafe { std::mem::transmute(app) };
        return sets();
    }
    fallback_sets()
}

/// What this library offers the signed packages it runs: the host profile
/// ([`nsh_engine::host_profile()`]) of the UI sets its engines serve
/// ([`ui_sets`]). Verifying a package (`NshTrust.openPackage`) and choosing
/// a downloaded one checks against it, and `NshTrust.getHostProfile` hands
/// it to Java.
#[cfg(feature = "js")]
pub(crate) fn host_profile() -> nsh_engine::package::HostProfile {
    nsh_engine::host_profile(&ui_sets())
}

/// `nsh/base` for a library that exports no sets: every part for JS apps,
/// which make components by name. A Rust app always exports its sets
/// ([`ui_sets!`]), so without `js` only the core part is registered and the
/// linker can drop the components the app never makes.
#[cfg(feature = "js")]
fn fallback_sets() -> Vec<nsh_core::element::Registry> {
    vec![nsh_base::registry()]
}

#[cfg(not(feature = "js"))]
fn fallback_sets() -> Vec<nsh_core::element::Registry> {
    vec![nsh_base::registry_of([
        nsh_base::parts::core as nsh_base::parts::Part
    ])]
}

/// Returns the crate component registration callback exported via [`components!`].
pub(crate) fn app_components_fn() -> Option<fn(&Components)> {
    // SAFETY: looks up a symbol of the loaded libraries; [`components!`]
    // defines it with this signature in a library built with this crate.
    let app = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"nsh_app_components".as_ptr()) };
    if app.is_null() {
        return None;
    }
    // SAFETY: as above.
    Some(unsafe { std::mem::transmute::<*mut c_void, fn(&Components)>(app) })
}

/// Registers the app crate's native components (`#[native_components(android)]`)
/// on every `NshView` created from this `libnsh.so`.
#[macro_export]
macro_rules! components {
    ($register:expr) => {
        #[unsafe(no_mangle)]
        fn nsh_app_components(components: &$crate::Components) {
            ($register)(components);
        }
    };
}

/// Makes this library an app's `libnsh.so` that serves `$sets` (an
/// expression giving the `Vec<Registry>` of `nsh/base` and the app's
/// own Rust components): `nsh run` builds one for apps with `"rust"` in
/// `nsh.json`.
#[macro_export]
macro_rules! ui_sets {
    ($sets:expr) => {
        #[unsafe(no_mangle)]
        fn nsh_app_ui_sets() -> ::std::vec::Vec<$crate::Registry> {
            $sets
        }
    };
}
/// Makes `$root` (an expression giving a [`Root`]) the root of
/// an app of Rust only (`nsh.json` `"root"`) in this development library:
/// what it runs when its dev server publishes the app as the host's root
/// (`nsh test --target android` of such an app) instead of a bundle.
#[macro_export]
macro_rules! root {
    ($root:expr) => {
        #[unsafe(no_mangle)]
        fn nsh_app_root() -> $crate::Root {
            $root
        }
    };
}

/// The app's Rust root, if this library has one ([`root!`]).
#[cfg(feature = "dev")]
fn app_root() -> Option<Root> {
    // SAFETY: looks up a symbol of the loaded libraries; [`root!`] defines
    // it with this signature, in a library built with this crate.
    let root = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"nsh_app_root".as_ptr()) };
    if root.is_null() {
        return None;
    }
    // SAFETY: as above.
    let root: fn() -> Root = unsafe { std::mem::transmute(root) };
    Some(root())
}

/// The JNI bindings [`main`] expands to.
pub use jni;

/// Runs `f` with the current thread's JNI env (attaching the thread to the
/// VM for good), inside a local frame, for Rust code that calls into Java
/// ([`activity`], an nshm's own calls): what `f` returns, or why it failed
/// (returns `Err(jni::errors::Error::NullPtr(_))` before `JNI_OnLoad`
/// initializes JNI state; a Java exception is described to the log and
/// cleared, so later calls work). Any thread, once the library is loaded.
pub fn with_env<R>(
    f: impl FnOnce(&mut jni::JNIEnv<'_>) -> jni::errors::Result<R>,
) -> jni::errors::Result<R> {
    java::try_with_env(f)
}
use jni::{JavaVM, sys::jint};

/// Called by the VM when `System.loadLibrary("nsh")` runs.
#[unsafe(no_mangle)]
pub extern "system" fn JNI_OnLoad(vm: JavaVM, _: *mut c_void) -> jint {
    logger::log_panics();
    match java::init(vm) {
        // Chinese and Japanese words for long presses and double taps.
        Ok(()) => {
            nsh_core::words::install(words::word_at);
            #[cfg(feature = "updater")]
            nsh_core::runtime::set_android_updater(std::sync::Arc::new(updater::AndroidUpdater));
        }
        Err(err) => logger::early_error!("nsh: JNI setup failed: {err}"),
    }
    jni::sys::JNI_VERSION_1_6
}

/// Makes this library a Rust app's `libnsh.so` (built by
/// `nsh package --rust`): defines `Native.runRust`, which `AppActivity`
/// calls to run `$root` (a [`nsh_engine::Root`]).
#[macro_export]
macro_rules! main {
    ($root:expr) => {
        #[unsafe(no_mangle)]
        extern "system" fn Java_com_longbridge_nsh_Native_runRust(
            _: $crate::jni::JNIEnv<'_>,
            _: $crate::jni::objects::JClass<'_>,
            handle: $crate::jni::sys::jlong,
        ) {
            $crate::run_root(handle, $root);
        }
    };
}
