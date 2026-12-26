//! Code shared by `nsh-platform-macos` and `nsh-platform-ios` (and their
//! release runners: `unified_log`): both build on the same Apple frameworks
//! for these. A crate of its own so each backend builds from its published
//! package (a `#[path]` into a sibling crate does not ship with it).
#![cfg(any(target_os = "macos", target_os = "ios"))]

pub mod audio;
// `backgroundClip: "text"` painting of the macOS and iOS text views, no API
// of apps': hidden from the docs, so it stays out of what NSH keeps
// compatible.
#[doc(hidden)]
pub mod background_clip;
// Each side's part of a box whose border sides differ, for the backends'
// rings, no API of apps': hidden from the docs, so it stays out of what NSH
// keeps compatible.
#[doc(hidden)]
pub mod border_parts;
// The colors the macOS and iOS canvases paint with, kept across replays, no
// API of apps': hidden from the docs, so it stays out of what NSH keeps
// compatible.
#[doc(hidden)]
pub mod canvas_colors;
pub mod canvas_image;
// Cached blurred shadows of the macOS and iOS canvases, no API of apps':
// hidden from the docs, so it stays out of what NSH keeps compatible.
#[doc(hidden)]
pub mod canvas_shadow;
// CoreText attribute keys, RTL decoration spans and truncated-line alignment
// shared by `nsh-platform-macos` and `nsh-platform-ios`, no API of apps':
// hidden from the docs, so it stays out of what NSH keeps compatible.
#[doc(hidden)]
pub mod core_text;
// Two generations of the fonts and paragraph styles the macOS and iOS text
// engines make, no API of apps': hidden from the docs, so it stays out of
// what NSH keeps compatible.
#[doc(hidden)]
pub mod generations;
pub mod handoff;
// Keeping every window of an AppKit app off the screen while it draws, for
// the macOS and GPUI development hosts' `--headless`, no API of apps': hidden
// from the docs, so it stays out of what NSH keeps compatible.
#[cfg(target_os = "macos")]
#[doc(hidden)]
pub mod headless;
// Which images of a decoded file the macOS and iOS backends show, no API of
// apps': hidden from the docs, so it stays out of what NSH keeps compatible.
#[doc(hidden)]
pub mod image_source;
// Pictures of layer trees for the macOS and iOS shader views, shared elements
// and page transitions, no API of apps': hidden from the docs, so it stays out
// of what NSH keeps compatible.
#[doc(hidden)]
pub mod layer_picture;
// Where layer trees draw and which backdrop readers share one picture, for
// the macOS and iOS shader views, no API of apps': hidden from the docs, so
// it stays out of what NSH keeps compatible.
#[doc(hidden)]
pub mod layer_reach;
// The user's short date format behind `localeSettings()`'s
// `shortDatePattern`, read by the backends' environments, no API of apps':
// hidden from the docs, so it stays out of what NSH keeps compatible.
#[doc(hidden)]
pub mod locale;
#[doc(hidden)]
pub mod media_session;
// The path monitor and the cellular data permission behind `network()`,
// read by the backends' environments, no API of apps': hidden from the
// docs, so it stays out of what NSH keeps compatible.
#[doc(hidden)]
pub mod network;
pub mod notifications;
// ImageIO's decoding and encoding of the images the macOS and iOS pickers
// prepare, no API of apps': hidden from the docs, so it stays out of what
// NSH keeps compatible.
#[doc(hidden)]
pub mod picked_image;
// Pixel buffers as Core Graphics images for the macOS and iOS image loaders,
// no API of apps': hidden from the docs, so it stays out of what NSH keeps
// compatible.
#[doc(hidden)]
pub mod rgba;
// Whether a view shows through the ancestors that clip it, for the backends'
// view trees, no API of apps': hidden from the docs, so it stays out of what
// NSH keeps compatible.
#[doc(hidden)]
pub mod sight;
// How drawn text splits into screen reader elements on macOS and iOS, no API
// of apps': hidden from the docs, so it stays out of what NSH keeps compatible.
#[doc(hidden)]
pub mod text_access;
// The logger NSH's release runners and its iOS SDK install, no API of apps':
// hidden from the docs, so it stays out of what NSH keeps compatible.
#[doc(hidden)]
pub mod unified_log;
// The `WKDownload` transport iOS and macOS share, no API of apps': hidden
// from the docs, so it stays out of what NSH keeps compatible.
#[doc(hidden)]
pub mod web_download;
pub mod web_evaluation;
pub mod web_scheme;
// The segmenter behind `nsh_core::words`, installed by the backends, no API
// of apps'.
#[doc(hidden)]
pub mod words;
