//! Linux backend for nsh: GTK 4 widgets for views, Pango for text.
//!
//! - Each node is an [`view::NshView`] (a `gtk::Widget` subclass) placed
//!   at the frame the core laid out and drawn with GSK render nodes
//!   (background, borders, shadows, text glyphs, images); text fields,
//!   web views and videos are GTK widgets hosted in their node's view.
//! - The engine runs on its own thread ([`nsh_engine::Engine`]); each
//!   commit is one hop to the GTK main loop ([`surface`]).
//! - Text is shaped and broken into lines by Pango on the engine thread;
//!   the main thread only draws the glyph runs it produced ([`text`]).
//! - Native animations run on the root's frame clock ([`animation`]).
//!
//! [`AppView`] is one surface as a widget (for embedding); [`run_app`]
//! opens one in a window. Off Linux this crate is empty.

#![cfg(target_os = "linux")]

mod access;
#[cfg(feature = "dev")]
mod agent;
mod animation;
mod app;
mod audio;
mod canvas;
mod chrome;
mod decor;
mod desktop_file;
#[cfg(feature = "dev")]
pub mod dev;
mod file_drop;
mod file_requests;
mod fps;
mod global_shortcut;
mod gpu;
#[cfg(test)]
mod gtk_test;
mod image;
mod input;
mod key_focus;
mod keyboard;
mod keymap;
mod links;
mod login_item;
mod media_session;
mod menu_style;
mod mount;
mod native;
mod navigation;
mod notifications;
mod plugin_surface;
mod popup;
mod presenting;
mod quit_request;
mod scroll;
mod selectable_view;
mod session;
mod shader;
// Without GStreamer (the feature `sound`), a stand-in whose loads fail
// as not supported.
#[cfg(feature = "sound")]
mod gst;
#[cfg_attr(not(feature = "sound"), path = "sound_off.rs")]
mod sound;
mod surface;
#[cfg(feature = "dev")]
mod synth;
mod system;
mod text;
mod text_input;
mod transition;
mod tray;
mod view;
mod window;
#[cfg(feature = "dev")]
mod xtest;

pub use gtk4;
pub use nsh_core::{
    FocusDirection, file_type,
    platform::{Appearance, Locale},
};
pub use nsh_engine::{
    App, Bundle, ByteSize, CacheLocation, CacheOptions, CachePolicy, Limits, Root,
};

#[cfg(feature = "js")]
pub use crate::app::host_profile;
#[cfg(feature = "dev")]
pub use crate::app::set_root;
pub use crate::{
    app::{AppOptions, AppSource, AppView, run_app, set_components, set_ui_sets},
    image::AssetBase,
    links::set_exec_args,
    native::{ComponentContext, ComponentFactory, Components, NativeComponent},
    presenting::{native_view, presenting_window},
    tray::{on_tray_lost, tray_registered},
};
