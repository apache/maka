//! What the JS side is decoded with and typed from, so the two cannot
//! drift apart: the animation graph's codes ([`protocol`]), the canvas
//! operations and their decoding ([`canvas`], with [`ops`]'
//! `#[derive(JsOps)]`), the style types ([`style`]), the host elements'
//! props ([`host`]: their decoding and types, from `#[derive(HostProps)]`
//! on [`crate::Prop`]) and the easings and layout animations ([`animation`]).
//! The decoders in `nsh-js` match on the same constants and call the
//! derived decoders, and their declarations go into the ones apps are
//! checked against (`nsh-js` `declarations.rs`).

/// nsh's own native ES modules, which bundles compiled with nsh's JSX
/// compiler import (served by `nsh-js`, left as imports by the bundler):
/// `nsh`, the API apps write against; `nsh:rt`, the renderer compiled JSX
/// calls; `nsh/desktop`, `nsh/mobile` and `nsh/web`, the platforms' APIs;
/// `nsh/extensions`, the extension packages a run has. Registries
/// add theirs (`Registry::specifier`: `nsh/base`, an app's set) or the
/// functions of nsh's own (`Image.getSize` on `nsh`, `nsh/mobile`'s
/// `BackHandler`).
pub const NATIVE_MODULES: &[&str] = &[
    "nsh",
    "nsh:rt",
    "nsh/desktop",
    "nsh/extensions",
    "nsh/i18n",
    "nsh/mobile",
    "nsh/rtc",
    "nsh/web",
];

/// The exact gpui-shell standard catalog, using canonical bare specifiers.
/// Privileged entries route through NSH capability adapters.
pub const STANDARD_MODULES: &[&str] = &[
    "buffer",
    "console",
    "crypto",
    "fs/promises",
    "net",
    "os",
    "path",
    "process",
    "url",
    "websocket",
    "zlib",
];

/// Whether a module is a standard builtin with its canonical spelling.
pub fn is_standard_module(name: &str) -> bool {
    STANDARD_MODULES.contains(&name)
}

/// The globals the standard module `crypto` defines: Web Crypto's `crypto`
/// and its classes. A runtime built without `crypto` (`nsh-js`'s feature)
/// has none of them, so code that names one needs a runtime with it (the
/// bundler's `NativeUse::global_crypto`).
pub const CRYPTO_GLOBALS: &[&str] = &["crypto", "Crypto", "SubtleCrypto", "CryptoKey"];

/// The module name of an app's bundle (its entry chunk): stack traces show
/// `bundle.js:LINE:COL`, and the chunks of a split bundle import it as
/// `./bundle.js`.
pub const ENTRY_CHUNK: &str = "bundle.js";

/// Whether `id` is a valid extension id: one plain path segment with no
/// path separators, URL/chunk delimiters (`#`, `?`, `:`, `%`), leading `.`
/// or control characters.
fn is_valid_extension_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('.')
        && !id.chars().any(|c| c.is_control() || "/\\:?#%".contains(c))
}

/// The module name of extension `id`'s code (`ext/<id>.js`): its entry in
/// the chunk table, which `nsh/extensions` imports, which its stack frames
/// show, and which its errors are attributed by ([`extension_of_chunk`]).
pub fn extension_chunk(id: &str) -> String {
    format!("ext/{id}.js")
}

/// The extension whose code module `name` is (`ext/<id>.js` or
/// `ext/<id>#<generation>.js`): an id of one path segment, nothing that makes
/// it another path or URL.
pub fn extension_of_chunk(name: &str) -> Option<&str> {
    let rest = name.strip_prefix("ext/")?.strip_suffix(".js")?;
    let id = match rest.split_once('#') {
        Some((id, generation)) => {
            let valid_gen = !generation.is_empty()
                && generation != "0"
                && generation.bytes().all(|b| b.is_ascii_digit());
            if !valid_gen {
                return None;
            }
            id
        }
        None => rest,
    };
    is_valid_extension_id(id).then_some(id)
}

/// The global function a split bundle's dynamic imports call (the bundler
/// rewrites `import("./Screen.js")` into `__nsh_import("Screen.js",
/// ["shared.js"])`): it makes the chunk and the chunks it imports
/// statically available (on the web, fetched), then imports the first.
pub const IMPORT_CHUNK: &str = "__nsh_import";

/// Constants of encoded operations and a table of them for the generators.
macro_rules! codes {
    ($table:ident: $($(#[doc = $doc:literal])* $name:ident = $value:literal),* $(,)?) => {
        $(
            #[doc = concat!("`", stringify!($name), "`.")]
            $(#[doc = $doc])*
            pub const $name: i32 = $value;
        )*

        /// The codes by name, with their documentation (the operands).
        pub const $table: &[(&str, i32, &str)] = &[$((stringify!($name), $value, concat!($($doc),*))),*];
    };
}

pub mod animation;
pub mod canvas;
pub mod host;
pub(crate) mod host_values;
mod limits;
pub mod ops;
pub mod protocol;
pub mod style;

pub use limits::{HostLimits, Limits};

#[cfg(test)]
mod tests {
    #[test]
    fn extension_chunks_name_one_extension() {
        assert!(super::is_valid_extension_id("com.example.tools"));
        assert!(!super::is_valid_extension_id(""));
        assert!(!super::is_valid_extension_id("."));
        assert!(!super::is_valid_extension_id(".."));
        assert!(!super::is_valid_extension_id("a/b"));
        assert!(!super::is_valid_extension_id("a#1"));
        assert_eq!(
            super::extension_chunk("com.example.tools"),
            "ext/com.example.tools.js"
        );
        assert_eq!(
            super::extension_of_chunk("ext/com.example.tools.js"),
            Some("com.example.tools")
        );
        assert_eq!(
            super::extension_of_chunk("ext/com.example.tools#2.js"),
            Some("com.example.tools")
        );
        for other in [
            "bundle.js",
            "ext/.js",
            "ext/a/b.js",
            "ext/../a.js",
            "ext/a.mjs",
            "ext/a:b.js",
            "ext/a#.js",
            "ext/a#0.js",
            "ext/a#abc.js",
            "ext/a#1#2.js",
            "ext/#1.js",
            "ext/../a#1.js",
            "x/ext/a.js",
        ] {
            assert_eq!(super::extension_of_chunk(other), None, "{other}");
        }
    }

    #[test]
    fn renderers_decode_state_styles_and_part_classes_by_one_table() {
        use super::host::{part_class_prop, style_patch_prop};
        use crate::{Prop, Tag};
        for (name, expected) in [
            ("activeStyle", Prop::ActiveStyle(None)),
            ("hoverStyle", Prop::HoverStyle(None)),
            ("focusStyle", Prop::FocusStyle(None)),
            ("disabledStyle", Prop::DisabledStyle(None)),
            ("selectedStyle", Prop::SelectedStyle(None)),
            ("checkedStyle", Prop::CheckedStyle(None)),
            ("indeterminateStyle", Prop::IndeterminateStyle(None)),
            ("expandedStyle", Prop::ExpandedStyle(None)),
            ("pressedStyle", Prop::PressedStyle(None)),
            ("focusWithinStyle", Prop::FocusWithinStyle(None)),
            ("focusVisibleStyle", Prop::FocusVisibleStyle(None)),
            ("headerStyle", Prop::HeaderStyle(None)),
        ] {
            assert_eq!(
                style_patch_prop(name).map(|prop| prop(None)),
                Some(expected),
                "{name}"
            );
        }
        assert!(style_patch_prop("style").is_none());
        assert_eq!(
            part_class_prop("headerClass", Some(Tag::Screen)).map(|prop| prop("bg-red-500".into())),
            Some(Prop::HeaderClass("bg-red-500".into()))
        );
        assert_eq!(
            part_class_prop("contentClass", Some(Tag::List)).map(|prop| prop("p-1".into())),
            Some(Prop::ListContentClass("p-1".into()))
        );
        assert!(part_class_prop("contentClass", Some(Tag::Scroll)).is_none());
        assert!(part_class_prop("class", Some(Tag::View)).is_none());
    }

    #[test]
    fn the_declarations_match_the_tables() {
        let canvas = super::canvas::declarations();
        assert!(
            canvas.contains("  moveTo(x: CanvasNumber, y: CanvasNumber): void;"),
            "{canvas}"
        );
        assert!(canvas.contains("counterclockwise?: boolean): void;"));
        assert!(canvas.contains("  lineCap: LineCap;"));
        assert!(canvas.contains("export type LineCap = \"butt\" | \"round\" | \"square\";"));
        let style = super::style::declarations();
        // Every property the core parses has a type, in its interface.
        for (name, ts) in [
            ("boxShadow", "string | BoxShadowLayer[]"),
            ("textShadow", "string | TextShadowLayer[]"),
            ("gridTemplateColumns", "string"),
            ("transform", "string | TransformStep[]"),
            ("rotate", "string | number | AnimatedNode"),
            ("tintColor", "ColorValue"),
            ("glassTintColor", "ColorValue"),
            (
                "display",
                "\"flex\" | \"grid\" | \"block\" | \"flow-root\" | \"none\"",
            ),
        ] {
            assert!(style.contains(&format!("  {name}?: {ts};")), "{name}");
        }
        assert!(!style.contains("backdropMaterial"));
        // Style keys, not props.
        for key in [
            "numberOfLines",
            "textOverflow",
            "userSelect",
            "pointerEvents",
        ] {
            assert!(style.contains(&format!("  {key}?: ")), "{key}");
        }
        let text = style.find("export interface TextStyle").unwrap();
        assert!(style[text..].contains("  textDecorationStyle?:"));
        // Each host prop and event in the interface of the elements it is for.
        let elements = super::host::declarations();
        assert!(
            elements
                .contains("alignItems?: \"stretch\" | \"flex-start\" | \"center\" | \"flex-end\";")
        );
        assert!(
            elements.contains("export interface MacOsBackdrop {\n  material?: MacOsBackdropMaterial;\n  blending?: MacOsBackdropBlending;\n  state?: MacOsBackdropState;\n}")
        );
        assert!(elements.contains("export type MacOsBackdropMaterial = \"titlebar\" | \"selection\" | \"menu\" | \"popover\" | \"sidebar\" | \"headerView\" | \"sheet\" | \"windowBackground\" | \"hudWindow\" | \"fullScreenUI\" | \"toolTip\" | \"contentBackground\" | \"underWindowBackground\" | \"underPageBackground\";"));
        assert!(
            elements.contains(
                "export type MacOsBackdropBlending = \"withinWindow\" | \"behindWindow\";"
            )
        );
        assert!(elements.contains(
            "export type MacOsBackdropState = \"followsWindowActiveState\" | \"active\" | \"inactive\";"
        ));
        assert!(elements.contains(
            "export interface ScrollEdgeElement {\n  scrollView: ViewRef;\n  edge?: ScrollEdge;\n}"
        ));
        assert!(elements.contains("export type ScrollEdge = \"top\" | \"bottom\";"));
        assert!(elements.contains(
            "export interface WindowsBackdrop {\n  material: WindowsBackdropMaterial;\n}"
        ));
        assert!(elements.contains("export type WindowsBackdropMaterial = \"blur\";"));
        assert!(elements.contains(
            "export type AuxClickEvent = Pick<MouseEvent, \"position\" | \"pagePosition\" | \"modifiers\"> &\n  ({ button: Exclude<MouseButton, \"left\"> } | { button: \"other\"; nativeButton: number });"
        ));
        for (interface, prop) in [
            ("HostProps", "  onPress?: (e: PressEvent) => void;"),
            ("HostProps", "  onLongPress?: (e: PressEvent) => void;"),
            ("HostProps", "  onPressDown?: (e: PressEvent) => void;"),
            ("HostProps", "  onPressUp?: (e: PressEvent) => void;"),
            ("HostProps", "  onMouseUp?: (e: MouseEvent) => void;"),
            ("HostProps", "  onAuxClick?: (e: AuxClickEvent) => void;"),
            ("HostProps", "  onLayout?: (e: { bounds: Bounds }) => void;"),
            ("AndroidHostProps", "  elevation?: number;"),
            ("IOSHostProps", "  backdropMaterial?: BackdropMaterial;"),
            ("IOSHostProps", "  largeContentSymbol?: string;"),
            ("IOSHostProps", "  scrollEdgeElement?: ScrollEdgeElement;"),
            ("MacOSHostProps", "  backdrop?: MacOsBackdrop;"),
            ("WindowsHostProps", "  backdrop?: WindowsBackdrop;"),
            ("InputHostProps", "  keyboardType?: KeyboardType;"),
            (
                "InputHostProps",
                "  onChange?: (e: { value: string }) => void;",
            ),
            (
                "InputHostProps",
                "  onSubmit?: (e: { text: string }) => void;",
            ),
            ("InputHostProps", "  masked?: boolean;"),
            ("InputHostProps", "  readonly?: boolean;"),
            ("IOSInputHostProps", "  inputAccessoryViewID?: string;"),
            (
                "IOSInputHostProps",
                "  keyboardAppearance?: KeyboardAppearance;",
            ),
            (
                "ImageHostProps",
                "  onLoad?: (e: { size: PixelSize }) => void;",
            ),
            (
                "TextHostProps",
                "  textSource?: { id: string; offset: number; segments?: never } | { id: string; offset?: never; segments: { start: number; end: number; sourceStart: number; sourceEnd: number; kind: \"literal\" | \"replacement\" }[] };",
            ),
            (
                "VideoHostProps",
                "  onLoad?: (e: { duration: number; size: PixelSize }) => void;",
            ),
            ("VideoHostProps", "  audioSession?: AudioSession;"),
            ("VideoHostProps", "  poster?: string;"),
            (
                "ScrollingHostProps",
                "  decelerationRate?: \"normal\" | \"fast\" | number;",
            ),
            (
                "ScrollingHostProps",
                "  onScroll?: (e: ScrollEvent) => void;",
            ),
            (
                "ScrollingHostProps",
                "  onScrollIntent?: (e: { intent: \"start\" | \"end\" | \"scroll\"; delta?: number }) => void;",
            ),
            ("HostProps", "  onFocus?: () => void;"),
            ("HostProps", "  onBlur?: () => void;"),
            ("ListHostProps", "  contentStyle?: ListContentStyle;"),
            (
                "ListHostProps",
                "  onContentSizeChange?: (e: { size: Size }) => void;",
            ),
            ("DialogHostProps", "  presentation?: ModalPresentation;"),
            ("DialogHostProps", "  closeOnEscape?: boolean;"),
            ("IOSDialogHostProps", "  zoomTransition?: string;"),
            ("NavPageHostProps", "  headerBackTitle?: string;"),
            ("NavPageHostProps", "  popOnBack?: boolean;"),
            ("HostProps", "  sharedScope?: string;"),
            // A page's scope is its heroes' and its zoom's.
            ("NavPageHostProps", "  sharedScope?: string;"),
            (
                "DesktopWebViewHostProps",
                "  allowsBackForwardNavigationGestures?: boolean;",
            ),
        ] {
            let at = elements
                .find(&format!("export interface {interface} {{"))
                .unwrap_or_else(|| panic!("{interface}"));
            let end = at + elements[at..].find("\n}").unwrap();
            assert!(elements[at..end].contains(prop), "{interface}: {prop}");
        }
        for kind in [crate::EventKind::Focus, crate::EventKind::Blur] {
            let (_, applies, handler, _) =
                super::host::EVENTS.iter().find(|e| e.0 == kind).unwrap();
            assert_eq!(*handler, "() => void");
            for tag in [
                crate::Tag::View,
                crate::Tag::Input,
                crate::Tag::Scroll,
                crate::Tag::List,
            ] {
                assert_ne!(
                    super::host::element_bits(tag) & applies,
                    0,
                    "{kind:?} on {tag:?}"
                );
            }
        }
        assert!(elements.contains(
            "export type KeyboardType = \"default\" | \"number-pad\" | \"decimal-pad\" | \"numeric\" | \"numbers-and-punctuation\""
        ));
        assert!(
            elements
                .contains("export type KeyboardAppearance = \"default\" | \"light\" | \"dark\";")
        );
        let animation = super::animation::declarations();
        assert!(animation.contains("  back(s?: number): EasingCurve;"));
        assert!(
            animation.contains("export type LayoutAnimationType = \"easeInEaseOut\" | \"spring\"")
        );
        assert!(animation.contains("  readonly scaleXY: \"scaleXY\";"));
        // What the runtime sets itself is not part of the types.
        for internal in [
            "splice?",
            "cellIndex?",
            "tailwindTheme?",
            "headerSlot?",
            "onChangeText?",
            "onDismiss?",
            "onRequestClose?",
            "selectionColor?",
            "placeholderTextColor?",
        ] {
            assert!(!elements.contains(internal), "{internal}");
        }
    }

    /// `MacOsViewProps` and `WindowsViewProps` (`popupMacos`, `popupWindows`
    /// of `nsh/base`'s popups) are typed as the views' `MacOSProps` and
    /// `WindowsProps` and pass on the keys those take: `backdrop`, the one
    /// each takes. A new macOS or Windows view prop is a field of theirs too,
    /// decoded in `element/host.rs` and bound in `nsh-base`'s
    /// `PopupPlatform`, or a popup would take it and drop it.
    #[test]
    fn platform_view_props_cover_the_platforms_host_props() {
        let elements = super::host::declarations();
        for (interface, only) in [
            ("MacOSHostProps", "backdrop?: MacOsBackdrop;"),
            ("WindowsHostProps", "backdrop?: WindowsBackdrop;"),
        ] {
            let start = elements
                .find(&format!("export interface {interface} {{\n"))
                .unwrap_or_else(|| panic!("{interface} is declared"));
            let body = &elements[start..];
            let body = &body[body.find('{').unwrap() + 1..body.find("\n}").unwrap()];
            let keys: Vec<&str> = body
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with("/*") && !l.starts_with('*'))
                .collect();
            assert_eq!(keys, [only], "{interface}");
        }
    }

    #[test]
    fn every_event_is_typed_or_internal() {
        use super::host::{EVENTS, INTERNAL_EVENTS};
        for kind in crate::EventKind::ALL {
            let typed = EVENTS.iter().any(|e| e.0 == *kind);
            let internal = INTERNAL_EVENTS.contains(kind);
            assert!(
                typed != internal,
                "{}: give it a handler type in `EVENTS` or list it in `INTERNAL_EVENTS`",
                kind.prop_name()
            );
        }
    }
}
