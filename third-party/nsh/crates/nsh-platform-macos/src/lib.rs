//! macOS backend for nsh: AppKit views for nodes, CoreText for text.
//!
//! - Each node is an [`view::NshView`] (a flipped, layer-backed `NSView`
//!   subclass) at the frame the core laid out; Core Animation draws its
//!   background, borders, shadows and images, and its text and canvas
//!   drawings go into a content layer of its own (`drawLayer:inContext:`);
//!   text fields, web views and videos are AppKit views hosted in their
//!   node's view.
//! - The engine runs on its own thread ([`nsh_engine::Engine`]); each
//!   commit is one hop to the main queue ([`surface`]).
//! - Text is typeset by CoreText on the engine thread; the main thread
//!   only draws the lines it produced ([`text`]).
//! - Native animations run on the surface's display link, made from the
//!   root view of one of its windows that shows ([`surface`],
//!   [`animation`]).
//! - Desktop input as the Linux backend has it: the root view takes the
//!   mouse, wheel, trackpad and keyboard and picks views itself
//!   ([`input`]); scroll views keep offsets of their own ([`scroll`]).
//!
//! [`AppView`] is one surface as a view (for embedding); [`run_app`]
//! opens one in a window. Off macOS this crate is empty.

// `define_class!` recurses once per method of `view.rs`'s class.
#![recursion_limit = "256"]
#![cfg(target_os = "macos")]

mod access;
#[cfg(feature = "dev")]
mod agent;
mod animation;
mod app;
mod blur;
mod box_none;
mod canvas;
#[cfg(any(feature = "dev", feature = "terminal"))]
mod capture;
mod chrome;
mod decor;
#[cfg(feature = "dev")]
pub mod dev;
mod dock;
mod edit_menu;
mod file_drop;
mod file_requests;
mod fps;
mod global_shortcut;
mod gpu;
mod gpu_view;
mod image;
mod input;
mod keyboard;
mod keymap;
mod login_item;
mod mount;
mod native;
#[cfg(any(feature = "terminal", test))]
mod native_events;
mod navigation;
mod net;
mod panels;
mod picker;
mod plugin_surface;
mod pointer_lock;
mod popup;
mod presenting;
mod screen_color;
mod scroll;
mod selectable_view;
mod selection_menu;
mod shader;
mod sight;
// Shared with iOS.
use nsh_platform_apple::{audio, media_session, notifications};
mod surface;
#[cfg(feature = "dev")]
mod synth;
mod system;
#[cfg(feature = "terminal")]
mod terminal;
mod text;
mod text_input;
mod transition;
mod tray;
mod view;
mod visual;
mod window;
mod window_state;

pub use nsh_core::{
    FocusDirection,
    platform::{Appearance, Locale},
};
pub use nsh_engine::{
    App, Bundle, ByteSize, CacheLocation, CacheOptions, CachePolicy, Limits, Root, perf,
};
pub use objc2;
pub use objc2_app_kit;
pub use objc2_foundation;
#[cfg(feature = "terminal")]
pub use terminal::TerminalSurface;

#[cfg(feature = "js")]
pub use crate::app::host_profile;
#[cfg(feature = "dev")]
pub use crate::app::set_root;
pub use crate::{
    app::{
        ActivationPolicy, AppOptions, AppSource, AppView, WindowDisplay, on_external_quit,
        quit_app, run_app, run_app_with_config, set_components, set_ui_sets, try_quit_for_relaunch,
        with_running_view,
    },
    image::AssetBase,
    native::{ComponentContext, ComponentFactory, Components, NativeComponent},
    presenting::{native_view, presenting_view},
    system::system_locale_settings,
    text::CoreTextEngine,
};
