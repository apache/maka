//! Platform-independent core of nsh.
//!
//! The core receives [`Op`]s from the JS renderer, maintains the shadow tree,
//! converts styles to [`taffy`] layout, merges inline text into
//! [`AttributedText`], runs layout and finally emits a [`MountBatch`] of
//! [`MountItem`]s that a platform backend applies to native views.
//!
//! Everything here is single-threaded and allocation-conscious: the core runs
//! on the engine thread, between the JS host and the platform backend.

mod byte_size;
mod chunked_slab;
pub use byte_size::ByteSize;
pub mod access;
pub mod actions;
pub mod animation;
mod app_dirs;
pub mod audio;
pub mod canvas;
pub mod clipboard;
pub mod color;
mod core;
mod css;
mod css_named;
pub mod desktop;
pub mod detach_batch;
pub mod drag;
mod effects;
pub mod element;
pub mod fake;
pub mod file_dialog;
pub mod file_type;
pub mod filesystem;
pub mod flatten;
pub mod geometry;
pub mod gpu;
mod grid;
pub mod host_channel;
pub mod i18n;
pub mod id_table;
pub mod image;
pub mod input;
pub mod js;
pub mod keyboard;
pub mod keymap;
pub mod list_diff;
pub mod log_file;
pub mod main_thread;
pub mod media_session;
pub mod mobile;
mod mount;
pub mod navigation;
pub mod notifications;
pub mod open_url;
mod ops;
pub mod overlay;
pub mod picker;
pub mod platform;
#[doc(hidden)]
#[cfg(any(target_os = "android", all(test, unix)))]
pub mod pooled_tls;
pub mod prelude;
mod props;
pub mod reactive;
pub mod resource;
#[doc(hidden)]
pub mod restart;
pub mod runtime;
pub mod runtime_data;
pub mod scroll;
pub mod selection;
pub mod shader;
pub mod shape;
pub mod share_text;
pub mod single_instance;
pub mod space_bridge;
pub mod storage;
mod style;
#[cfg(feature = "svg")]
pub mod svg;
/// SVG without the renderer: recognized, never drawn.
#[cfg(not(feature = "svg"))]
#[path = "svg_off.rs"]
pub mod svg;
#[doc(hidden)]
pub mod words;

/// Expanded by `asset!`/`assets!` for an SVG file: fails the build when the
/// native runtime has no SVG renderer, instead of an image that never shows.
/// The web runtime leaves `svg` off on purpose: the browser draws SVG.
#[doc(hidden)]
#[macro_export]
#[cfg(any(feature = "svg", target_arch = "wasm32"))]
macro_rules! __require_svg {
    () => {};
}
#[doc(hidden)]
#[macro_export]
#[cfg(not(any(feature = "svg", target_arch = "wasm32")))]
macro_rules! __require_svg {
    () => {
        ::core::compile_error!(
            "this app uses SVG assets, but NSH was built without the `svg` feature: \
             add \"svg\" to the features of the crate's `nsh-core` dependency (a \
             `nsh-platform-*` dependency has it on by default; `default-features = \
             false` turns it off)"
        );
    };
}

/// Declares thread-local statics as std's `thread_local!` does; on Android
/// they share one OS key (`pooled_tls`). NSH's crates that an Android app
/// links declare every thread-local with it.
#[doc(hidden)]
#[macro_export]
#[cfg(target_os = "android")]
macro_rules! pooled_thread_local {
    ($($tt:tt)*) => {
        $crate::__pooled_statics!($($tt)*);
    };
}
#[doc(hidden)]
#[macro_export]
#[cfg(not(target_os = "android"))]
macro_rules! pooled_thread_local {
    ($($tt:tt)*) => {
        ::std::thread_local!($($tt)*);
    };
}
/// `pooled_thread_local!` on Android, here on every target so that the
/// host's tests expand it too.
#[doc(hidden)]
#[macro_export]
macro_rules! __pooled_statics {
    () => {};
    ($(#[$attr:meta])* $vis:vis static $name:ident: $t:ty = const $init:block; $($rest:tt)*) => {
        $(#[$attr])* $vis static $name: $crate::pooled_tls::LocalKey<$t> =
            $crate::pooled_tls::LocalKey::new(|| $init);
        $crate::__pooled_statics!($($rest)*);
    };
    ($(#[$attr:meta])* $vis:vis static $name:ident: $t:ty = const $init:block) => {
        $(#[$attr])* $vis static $name: $crate::pooled_tls::LocalKey<$t> =
            $crate::pooled_tls::LocalKey::new(|| $init);
    };
    ($(#[$attr:meta])* $vis:vis static $name:ident: $t:ty = $init:expr; $($rest:tt)*) => {
        $(#[$attr])* $vis static $name: $crate::pooled_tls::LocalKey<$t> =
            $crate::pooled_tls::LocalKey::new(|| $init);
        $crate::__pooled_statics!($($rest)*);
    };
    ($(#[$attr:meta])* $vis:vis static $name:ident: $t:ty = $init:expr) => {
        $(#[$attr])* $vis static $name: $crate::pooled_tls::LocalKey<$t> =
            $crate::pooled_tls::LocalKey::new(|| $init);
    };
}
pub mod tailwind;
mod text;
pub mod text_edit;
mod text_source;
pub mod time;
mod transform;
pub mod transition;
/// The URL parser's slot, which a web runtime fills from the browser.
#[doc(hidden)]
pub mod url_host;
pub mod url_scheme;
pub mod web_resource;
pub mod websocket;
pub mod webview;

// The derive macros name `::nsh_core`, also in this crate's own tests.
extern crate self as nsh_core;

#[doc(hidden)]
pub use drag::{CanDrop, DragEvent, DragValue};
/// The image header reader's slot (`imagesize`), which a web runtime fills
/// from a gate of its own.
#[doc(hidden)]
pub use image::header as image_header;
pub use ops::{Template, TemplateProp};
/// The values registered native components take and emit (props, events,
/// command arguments): JSON.
pub use serde_json::Value as JsonValue;
/// The WOFF and WOFF2 decoder's slot, which a web runtime fills from a gate
/// of its own.
#[doc(hidden)]
pub use text::woff;
#[doc(hidden)]
pub use text::{ApproxPrepared, TextLineBoundary, TextLineBreak};

#[doc(hidden)]
pub use crate::core::{PropRuns, ScrollListenerSnapshot, TakenOps};
pub use crate::{
    app_dirs::{cache_dir, data_dir},
    color::{Hsla, Rgba},
    core::{
        ApplyError, CommitPhases, Core, ListBind, ListScrollPosition, MAX_TREE_DEPTH, Measurement,
        WorkCounts, set_part_requester,
    },
    effects::{
        BackdropMaterial, BlendMode, BoxShadow, ClipInset, ClipPath, ColorStop, Cursor, Effects,
        Filter, Glass, GlassEffect, Gradient, GradientKind, GradientSize, KeyframeAnimation,
        Keyframes, MacOsBackdrop, MacOsBackdropBlending, MacOsBackdropMaterial, MacOsBackdropState,
        MacOsViewProps, Outline, Transition, TransitionProps, WindowsBackdrop,
        WindowsBackdropMaterial, WindowsViewProps, blur_radius, compose_color_matrices,
    },
    geometry::{Bounds, Corners, Edges, Point, Points, Size},
    image::ImageData,
    input::FocusDirection,
    keyboard::{KeyCapture, KeyEvent},
    mount::{
        AudioSession, FrameCarry, HeaderHeightsSource, HeroLink, ImageOptions, InputConfig,
        ModalConfig, MountBatch, MountItem, NO_NATIVE_HEADER, NativeProps, NavShader,
        PluginSurfaceProps, ScreenConfig, ScrollBehavior, StickyCell, VideoProps, ViewKind,
        WebProps,
    },
    ops::{
        AlertDialogRequest, AutoCapitalize, AutoFill, AuxClickButton, AuxClickEvent, BackPhase,
        BackProgressEvent, CellSlot, CoalescedSample, Command, ContextMenuEvent, DialogButton,
        DialogButtonStyle, DialogInput, EditAction, EventKind, EventMask, EventPayload, FadingEdge,
        FileContents, FpsMode, Haptic, HapticImpact, HapticNotification, HeaderItem,
        HeaderItemContent, HeaderSlot, HeaderSystemItem, HeaderTitleAlign, IMAGE_SCALES, ImageProp,
        ImageScales, ImageSource, KeyboardAppearance, KeyboardDismissMode, KeyboardTaps,
        KeyboardType, ListAlignment, ListContentStyle, ListViewport, ModalAnimation,
        ModalPresentation, ModalProp, MouseButton, MouseEvent, NativeProp, NodeId, Op, OverlayProp,
        PasteBehavior, PasteEvent, PastedFile, PayloadValue, PinchEvent, PinchPhase, PointerType,
        PressEvent, Prop, ROOT_ID, ResizeMode, ReturnKeyType, RevealOptions, ScreenAnimation,
        ScreenProp, ScrollAlignment, ScrollProp, ScrollbarSetting, SharedResize, SheetDetent,
        SnapAlignment, StatusBarConfig, StatusBarSetting, StatusBarStyle, SubmitBehavior, Tag,
        TextDrop, TouchEvent, TouchPhase, TouchPoint, TransitionFallback, Viewability, WebElement,
        WebInput, WebKey, WebLoad, WebSource, WheelDelta, WheelEvent, dialog_default_button,
    },
    props::{
        Accessibility, AccessibilityActionDef, AccessibilityCurrent, AccessibilityProp,
        AccessibilityRole, AccessibilityState, AccessibilityValue, Checked, EdgeInsets,
        GestureValues, LayoutAnimation, LayoutCurve, LayoutProperty, LayoutTransition, LiveRegion,
        PanActivation, PanDirection, PanEdge, PointerEvents, Ripple, ScrollEdge, ScrollEdgeElement,
        SwipeX, ViewProps,
    },
    space_bridge::{PluginSurfaceLimits, SpaceBridgeSink},
    style::{
        BorderStyle, Borders, Color, CornerRadii, DecorationDashes, DecorationStyle, EllipsizeMode,
        EnvVar, FamilyName, FontFamily, FontFeatureSettings, FontSmoothing, FontVariant,
        FontVariationSettings, GridTemplateValue, ImageRendering, LineHeight, ObjectPosition,
        PaintStyle, PositionAxis, PropertyValue, SkipInk, Style, StyleDecl, StyleError, StyleKey,
        StylePatch, StyleValue, SvgPaint, TextAlign, TextDecoration, TextShadow, TextStyle,
        TextTransform, TransformOrigin, TransformProperty, VerticalAlign, ViewStyle,
        css_font_families, decoration_strokes, font_families, for_each_font_family,
    },
    text::{
        ATTACHMENT_CHAR, Affinity, ApproxTextEngine, AttachmentAlignments, AttachmentCopyText,
        AttributedText, BackgroundBox, FontExtent, LinePiece, LinkHref, PrepareRequest,
        ResolvedTextStyle, SpanTestId, TextAttachment, TextBackground, TextEngine, TextGeometry,
        TextLayout, TextLine, TextLink, TextOptions, TextPosition, TextSpan, font_data,
        font_family, keep_font,
    },
    text_source::{ListSourceRows, TextSource, TextSourceKind, TextSourceSegment},
    transform::{
        Decomposed, MAX_TRANSFORMS, Matrix, Transform, TransformKind, TransformOp, translation,
    },
};
