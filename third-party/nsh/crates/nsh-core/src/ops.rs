use std::sync::Arc;

use crate::{
    animation::AnimationOp,
    element::PropEnum,
    geometry::{Bounds, DevicePixels, Percentage, Point, Points, Size},
    js::host::HostProps,
    overlay::{Align, OverlayAnchor, Placement, TooltipContent},
    props::{AccessibilityProp, EdgeInsets, LayoutAnimation, PanEdge, PointerEvents},
    style::{Color, Style, StylePatch},
};

/// Identifier of a node, assigned by the JS renderer.
///
/// Ids are small, dense and increasing, so the core indexes them directly.
pub type NodeId = u32;

/// Id of the surface root view. It exists before any JS runs.
pub const ROOT_ID: NodeId = 1;

/// Element tag of a host node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tag {
    /// A container view (`<view>`).
    View,
    /// A text block, or a span when nested in another text (`<text>`).
    Text,
    /// An image (`<image>`).
    Image,
    /// A scrolling container (`<scroll>`).
    Scroll,
    /// A virtualized list (`<list>`, created by the runtime's `List`).
    List,
    /// A recycled list cell (created by the runtime's `List`).
    Cell,
    /// A text field, or a text area when `multiline` (`<input>`).
    Input,
    /// A native navigation stack (`<stack>`); its children are screens.
    Stack,
    /// One screen of a stack (`<screen>`), laid out at the stack's size.
    Screen,
    /// A modal presented over everything (`<modal>`), laid out at the size
    /// the platform presents it at.
    Modal,
    /// A view placed in a screen's native header (`<headeritem slot>`),
    /// sized to its content.
    HeaderItem,
    /// A bar over the keyboard of the inputs naming its `nativeID`
    /// (`<inputaccessory>`, iOS), as wide as the window and as tall as its
    /// content.
    InputAccessory,
    /// A 2D drawing (`<canvas>`, filled by [`Op::Draw`]).
    Canvas,
    /// A web page (`<webview>`).
    WebView,
    /// A video player (`<video>`).
    Video,
    /// A component the embedding app registered (`<native component>`,
    /// created by `nsh/native`'s `nativeComponent`).
    Native,
    /// A view shown on top of the root view it is in (`<overlay>`, TS:
    /// `Overlay` of `nsh`), outside its parent's layout and clipping, laid
    /// out on its own and placed by the core ([`crate::overlay`]).
    Overlay,
    /// A view whose box a shader draws, under its children (`<shader>`,
    /// TS: `Shader` of `nsh`; [`crate::shader`]).
    Shader,
    /// A view whose children draw through a shader (`<shadereffect>`, TS:
    /// `ShaderEffect` of `nsh`): what they draw is its `sample_content`.
    ShaderEffect,
    /// A view whose children change through a shader (`<shadertransition>`,
    /// TS: `ShaderTransition` of `nsh`): when its `value` changes, a picture
    /// of what they drew is its `sample_from`, what they draw its
    /// `sample_to`.
    ShaderTransition,
    /// The whole surface drawn through a shader (`<screeneffect>`, TS:
    /// `ScreenEffect` of `nsh`): what the surface draws is its
    /// `sample_content`. It takes no space and has no children.
    ScreenEffect,
    /// The whole surface changing through a shader (`<screentransition>`,
    /// TS: `ScreenTransition` of `nsh`), as a transition does for its
    /// children. It takes no space and has no children.
    ScreenTransition,
    /// A view whose box a renderer of the app's own draws with the GPU,
    /// under its children (`<gpuview>`, TS: `gpuView` of `nsh`;
    /// [`crate::gpu`]).
    GpuView,
    /// An isolated plugin sub-surface (`<pluginsurface>`, TS: `PluginSurface`).
    PluginSurface,
}

impl Tag {
    /// Parses a host element's name (what `nsh:rt`'s `element` takes).
    #[inline]
    pub fn from_name(name: &str) -> Option<Tag> {
        Some(match name {
            "view" => Tag::View,
            "text" => Tag::Text,
            "image" => Tag::Image,
            "scroll" => Tag::Scroll,
            "list" => Tag::List,
            "cell" => Tag::Cell,
            "input" => Tag::Input,
            "stack" => Tag::Stack,
            "screen" => Tag::Screen,
            "modal" => Tag::Modal,
            "headeritem" => Tag::HeaderItem,
            "inputaccessory" => Tag::InputAccessory,
            "canvas" => Tag::Canvas,
            "webview" => Tag::WebView,
            "video" => Tag::Video,
            "native" => Tag::Native,
            "overlay" => Tag::Overlay,
            "shader" => Tag::Shader,
            "shadereffect" => Tag::ShaderEffect,
            "shadertransition" => Tag::ShaderTransition,
            "screeneffect" => Tag::ScreenEffect,
            "screentransition" => Tag::ScreenTransition,
            "gpuview" => Tag::GpuView,
            "pluginsurface" => Tag::PluginSurface,
            _ => return None,
        })
    }
}

macro_rules! events {
    ($($variant:ident = $prop:literal $(as $js:literal)?: $doc:literal,)*) => {
        /// An event a node can listen to.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #[repr(u8)]
        pub enum EventKind {
            $(#[doc = $doc] $variant,)*
        }

        impl EventKind {
            /// Every kind, in discriminant order (`ALL[k as usize] == k`).
            pub const ALL: &'static [EventKind] = &[$(EventKind::$variant,)*];

            /// Parses an event's protocol name such as `onPress` (what
            /// platforms send and log; [`EventKind::prop_name`]).
            #[inline]
            pub fn from_prop(name: &str) -> Option<EventKind> {
                match name {
                    $($prop => Some(EventKind::$variant),)*
                    _ => None,
                }
            }

            /// The protocol name of this event (platforms send and log it;
            /// apps name handlers with [`EventKind::handler_name`]).
            #[inline]
            pub const fn prop_name(self) -> &'static str {
                match self {
                    $(EventKind::$variant => $prop,)*
                }
            }

            /// The handler prop apps set for this event (`onChange` for
            /// [`EventKind::ChangeText`]); empty for the events only the
            /// runtime listens to (a dialog's dismissal, the root's back
            /// button), which no prop name sets.
            #[inline]
            pub const fn handler_name(self) -> &'static str {
                match self {
                    $(EventKind::$variant => events!(@js $prop $($js)?),)*
                }
            }

            /// Parses a handler prop name such as `onPress`
            /// ([`EventKind::handler_name`]).
            #[inline]
            pub fn from_handler(name: &str) -> Option<EventKind> {
                if name.is_empty() {
                    return None;
                }
                #[allow(unreachable_patterns)]
                match name {
                    $(events!(@js $prop $($js)?) => Some(EventKind::$variant),)*
                    _ => None,
                }
            }
        }
    };
    (@js $prop:literal) => { $prop };
    (@js $prop:literal $js:literal) => { $js };
}

// The order is part of the platform protocols (`encode.rs`, `Native.java`):
// append new kinds at the end.
events! {
    Press = "onPress": "A tap / click (payload: [`EventPayload::Press`] where the backend knows the pointer, else none).",
    LongPress = "onLongPress": "A press held for about half a second (payload as `Press`).",
    PanStart = "onPanStart": "A drag started (payload: [`EventPayload::Pan`]).",
    PanEnd = "onPanEnd": "A drag ended (payload: [`EventPayload::Pan`] with velocity).",
    Refresh = "onRefresh": "Pull-to-refresh was triggered on a scroll or list.",
    LoadMore = "onLoadMore": "A list was scrolled close to its end.",
    ScrollEnd = "onScrollEnd": "Scrolling came to rest (payload: [`EventPayload::Scroll`]).",
    Load = "onLoad": "An image loaded (payload: [`EventPayload::Image`]).",
    Error = "onError": "A source failed to load or a shader fill's pipeline was refused.",
    ChangeText = "onChangeText" as "onChange": "The user edited an input (payload: [`EventPayload::Text`]).",
    SubmitEditing = "onSubmitEditing" as "onSubmit": "The return key was pressed in an input (payload: [`EventPayload::Text`]).",
    Focus = "onFocus": "An input, or a view that takes presses, took the keyboard focus.",
    Blur = "onBlur": "An input, or a view that takes presses, lost the keyboard focus.",
    PressDown = "onPressIn" as "onPressDown": "A press went down on a pressable view (a finger, a pen or a mouse button; payload as `Press`).",
    PressUp = "onPressOut" as "onPressUp": "The press ended: released, moved away or cancelled (payload as `Press`).",
    Layout = "onLayout": "The frame changed (payload: [`EventPayload::Layout`], relative to the parent).",
    PinchStart = "onPinchStart": "A pinch started (payload: `scale`, `velocity`).",
    PinchEnd = "onPinchEnd": "A pinch ended (payload: `scale`, `velocity`).",
    RotationStart = "onRotationStart": "A two-finger rotation started (payload: `rotation`, `velocity`).",
    RotationEnd = "onRotationEnd": "A two-finger rotation ended (payload: `rotation`, `velocity`).",
    AccessibilityAction = "onAccessibilityAction": "An assistive technology performed an action (payload: `actionName`).",
    Dismiss = "onDismiss" as "": "A screen was popped or a modal dismissed by the user or the system (`NavPage`'s `onDismiss`, `Dialog`'s `onClose`).",
    RequestClose = "onRequestClose" as "": "The user tried to close a modal natively (Escape or the back button, a sheet swiped down; payload: `reason`: `\"cancel\"` or `\"swipe\"`, `\"cancel\"` when none); `Dialog`'s `onCancel` and `onOpenChange` (a press on its backdrop part is handled in JS).",
    Show = "onShow" as "": "A modal finished appearing (`Dialog`'s `onOpen`).",
    Insets = "onInsets": "The insets of a screen or modal changed (payload: `top`, `right`, `bottom`, `left`).",
    LoadStart = "onLoadStart": "A web view, video or image started loading.",
    Message = "onMessage": "A web page posted a message (payload: `data`).",
    NavigationStateChange = "onNavigationStateChange": "A web view navigated (payload: `url`, `title`, `loading`, `canGoBack`, `canGoForward`).",
    Progress = "onProgress": "Video playback progressed (payload: `currentTime`, `duration`).",
    End = "onEnd": "A video played to its end.",
    Buffer = "onBuffer": "A video started or stopped buffering (payload: `isBuffering`).",
    ViewableItemsChange = "onViewableItemsChange": "The range of visible list items changed (payload: `first`, `last`).",
    BackPress = "onBackPress" as "": "The Android back button was pressed and nothing native handled it (root only).",
    Scroll = "onScroll": "A scroll view moved, coalesced within a scroll phase (payload: `x`, `y`, `contentWidth`, `contentHeight`, `width`, `height`).",
    ScrollDragStart = "onScrollDragStart": "The user started dragging a scroll view (payload: [`EventPayload::Scroll`]).",
    ScrollDragEnd = "onScrollDragEnd": "The user let go of a scroll view (payload: [`EventPayload::Scroll`]).",
    MomentumStart = "onMomentumStart": "A scroll view started gliding after a fling (payload: [`EventPayload::Scroll`]).",
    MomentumEnd = "onMomentumEnd": "A scroll view stopped gliding (payload: [`EventPayload::Scroll`]).",
    Dialog = "onDialog": "An alert or action sheet closed (root only; payload: `id`, `index`, -1 when dismissed, and `value`, the text of its text field when it has one).",
    Touch = "onTouch": "Touches on the view or inside it, for the JS touch and responder handlers (payload: [`EventPayload::Touch`]).",
    SelectionChange = "onSelectionChange": "The selection (or caret) of an input moved (payload: `start`, `end` in UTF-16 units), or the selection of a selectable view changed (payload: `text`, the selected text as a copy gives it, empty once nothing is selected; `start`, where it starts in the view's whole text; `bounds`, the box around it in the view, to which the core adds `pageBounds`; `anchorNode` / `anchorNodeOffset` and `focusNode` / `focusNodeOffset`, the text node of each end and the offset in it, which the core and the runtime turn into `anchor` and `focus`, the list item each end is in).",
    KeyPress = "onKeyPress": "A key was pressed in an input (payload: `key`: the character, `Backspace` or `Enter`; on iOS also `start` and `end`, the range of the input's text, in UTF-16 units, the edit replaces).",
    LoadEnd = "onLoadEnd": "An image finished loading, or failed.",
    ImageInfo = "onImageInfo": "An `Image.getSize` / `Image.prefetch` request finished (root only; payload: `id`, `width` and `height` in pixels, or `error`).",
    TextLayout = "onTextLayout": "A text block was laid out (payload: [`EventPayload::TextLayout`]).",
    ContentSizeChange = "onContentSizeChange": "The content size of an input or list changed (payload: `width`, `height`; raised by the core).",
    BackRequest = "onBackRequest" as "onBackPress": "The user pressed back on a screen (the header's back button, Android back, the desktops' back keys and mouse button, the browser's back), whether or not `popOnBack` let it pop.",
    NativeEvent = "onNativeEvent": "A registered native component emitted an event (payload: [`EventPayload::Native`]).",
    Clipboard = "onClipboard": "A clipboard read finished (root only; payload: `id`, `has`: whether it holds what was asked; for text `text`, unless only `has` was asked; for an image `uri` (a `data:` URI), `width` and `height`, unless only `has` was asked, or `tooLarge` (its size in bytes) for one over `platform::clipboard::MAX_IMAGE_BYTES`; for files `files`, their `file:` URLs one per line).",
    KeyCommand = "onKeyCommand": "A key matched a binding of `keymap` (`nsh`) (root only; payload: the binding's id, [`crate::keymap::KeyBinding::id`]).",
    Menu = "onMenu": "A menu item was chosen: the application menu's or a context menu's (root only; desktops; payload: `id`), or a context menu closed (`closed`: true, after its item).",
    MouseEnter = "onMouseEnter": "The mouse came over the view or a view inside it (never on touches; payload: [`EventPayload::Mouse`]).",
    MouseLeave = "onMouseLeave": "The mouse left the view and the views inside it, or the window (payload: [`EventPayload::Mouse`], where it was last).",
    FileDragEnter = "onFileDragEnter": "A drag of local files or web links entered an eligible drop destination, on desktops, iOS and Android (payload: [`EventPayload::FileDrop`], or [`EventPayload::FileContents`] for contents and web links).",
    FileDragLeave = "onFileDragLeave": "A drag of local files or web links left its drop destination, on desktops, iOS and Android.",
    FileDrop = "onFileDrop": "Local files or web links were dropped (payload: [`EventPayload::FileDropAt`] with where they were let go, or [`EventPayload::FileDrop`] where the backend gives no point; [`EventPayload::FileContents`] for contents and web links).",
    MouseMove = "onMouseMove": "The mouse moved over the view or a view inside it, with or without a button down, or a modifier key changed while it rests there with none down (payload: [`EventPayload::Mouse`]; at most one per frame).",
    ContextMenu = "onContextMenu": "The secondary button was pressed over the view (payload: [`EventPayload::ContextMenu`]): the nearest listener around the view under the pointer hears it, unless a text input or selectable text is nearer.",
    CompositionChange = "onCompositionChange": "An input method's composition in an input or in a view that listens with `onTextInput` started, changed or ended (payload: `composing`, `text`: the text being composed, empty once it ends; after the committed text's `onChangeText` or `onTextInput`).",
    PressOutside = "onPressOutside": "A press went down outside an overlay, its anchor and the overlays inside it (payload: `pagePosition`, in the root view; raised by the core).",
    Cancel = "onCancel": "Escape or the Android back button was pressed while the overlay was the top one listening to it (raised by the core). A dialog shown above the overlay's root view takes the key first: the overlay hears it once no dialog is above.",
    Position = "onPosition": "The core placed an overlay (payload: `placement`, the side it went on, `x`, `y`, `width`, `height` in the root view, `availableWidth`, `availableHeight`: the room on that side).",
    Host = "onHost": "The embedding host answered a [`Command::HostCall`] or sent an event to `host`'s listeners (`nsh`) (root only; payload: [`EventPayload::Json`], `{ type: \"reply\", id, ok, value?, error? }` or `{ type: \"event\", event, payload }`).",
    Pick = "onPick": "A picker closed (root only; payload: [`EventPayload::Picked`], no files when cancelled).",
    LoadMoreAtStart = "onLoadMoreAtStart": "A list was scrolled close to its start after the user or a scroll command moved it (raised by the core).",
    OpenUrl = "onOpenUrl": "A [`Command::OpenUrl`] request finished (root only; payload: `id`, `opened`: whether the platform opened the URL).",
    CaretMove = "onCaretMove": "An input's caret moved: with its selection, or as its text scrolled or wrapped again (payload: `bounds`, the caret in the input; the core adds `pageBounds`, in the root view).",
    Paste = "onPaste": "The user pasted into an input (payload: [`EventPayload::Paste`]: the text, files with their bytes such as a screenshot, local files' URLs), before the `onChangeText` of the text it inserts.",
    ClipboardWrite = "onClipboardWrite": "A [`Command::SetClipboard`] or [`Command::SetClipboardItem`] finished, in the order of the writes (root only, platforms with [`crate::platform::Environment::clipboard_write_result`]; payload: `written`: whether the system clipboard took it).",
    ScreenColor = "onScreenColor": "A [`Command::PickScreenColor`] request finished (root only; payload: `id`, `color`: the color picked, packed `0xRRGGBBAA`, absent when cancelled).",
    FileRequest = "onFileRequest": "A [`Command::FileRequest`] finished (root only; payload: [`EventPayload::FileRequest`]).",
    Download = "onDownload": "A web view's download started, finished, failed or was cancelled (payload: `state`, `id`, `url`, `filename`, `path`, `source`; `bytes` once finished, `code` and `message` when it failed, `reason` when it was cancelled).",
    Notification = "onNotification": "The platform answered a [`Command::Notification`], or the user pressed a notification (root only; payload: the fields of [`crate::notifications::NotificationEvent`]).",
    UrlScheme = "onUrlScheme": "The system handed the app a URL that opens it (root only; payload: `url`, [`crate::url_scheme::URL`]); the core keeps those of the schemes the app claims ([`crate::url_scheme`]).",
    SecondInstance = "onSecondInstance": "A later launch of the app handed the running instance its command line (root only; desktops, nsh.json `singleInstance`; payload: [`EventPayload::Json`], [`crate::single_instance::SecondInstance::to_json`]).",
    Audio = "onAudio": "A sound or a player reported (root only; payload: [`EventPayload::Audio`]).",
    Window = "onWindow" as "": "A window of the app's own reported its state, a close press or that it closed (on its root node; desktops; payload: [`EventPayload::Window`]).",
    EditAction = "onEditAction" as "": "An action was chosen from the edit menu a [`Command::OpenEditMenu`] opened on an input (payload: `action`, an [`EditAction`]'s name); Paste is the input's own paste (`onPaste`), never reported.",
    Wheel = "onWheel": "A mouse wheel or touchpad scrolled over the view (payload: [`EventPayload::Wheel`]): the nearest listener around the view under the pointer hears it; one nearer than any scroll view under the pointer takes the wheel, so nothing scrolls or zooms natively ([`crate::input::wheel_listener`]).",
    Pinch = "onPinch": "A touchpad pinch over the view (payload: [`EventPayload::Pinch`]; macOS, Linux, GPUI, Safari): the nearest listener around the view under the pointer hears it; one nearer than any view that pinches natively takes it, so nothing zooms or pinches natively ([`crate::input::wheel_listener`]); a pinch stays on the view its start went to.",

    WebEvaluation = "onWebEvaluation" as "": "A native WebView evaluation reply (internal; payload: id and a JSON envelope string data).",
    MouseUp = "onMouseUp": "A mouse button was released over the view or a view inside it (payload: [`EventPayload::Mouse`], its `button` naming the released one, with where and the modifiers). The primary button's release also reports `onPressUp`.",
    CanvasImage = "onCanvasImage": "A [`Command::RenderCanvas`] request finished (root only; payload: [`EventPayload::CanvasImage`]).",
    KeyDown = "onKeyDown": "A hardware key went down on the focused view or a view inside it (payload: [`EventPayload::Key`]). Notifications bubble to enabled listening ancestors within the same native window; returning from the listener cannot change handling, and `default_prevented` reports the mounted capture policy's decision for this transition. A focused native input reports only the keys it does not use (a function key, or Tab on a single-line input): it keeps the keys that edit it.",
    KeyUp = "onKeyUp": "A hardware key came up on the focused view (payload: [`EventPayload::Key`]), with `default_prevented` as the capture policy decided for this transition and `cancelled` when the platform cancelled the release (for example Android's `FLAG_CANCELED`). It bubbles to enabled ancestors as `onKeyDown` does. Not every key down gets its up: when `lifecycle()` leaves `Active`, the view loses the focus, or the app opens a menu or an alert while a key is held, treat the keys held as released. A focused native input reports only the keys it lets through, as `onKeyDown` says.",
    WebViewReply = "onWebViewReply" as "": "A [`Command::WebViewRequest`] was carried out (the web view it was sent to; payload: [`EventPayload::Json`], `{ id, ok, value }` or `{ id, ok, error }`; the core answers the request's typed result and it reaches no listener).",
    DownloadPending = "onDownloadPending" as "": "A web view's page asked to download a file and waits for the app's destination (payload: [`EventPayload::Json`]; handed to Rust's `WebView::on_download_pending`, not to a JS listener).",
    DownloadOffer = "onDownloadOffer" as "": "A platform holds a download for the core (payload: [`EventPayload::Json`], [`crate::webview::DownloadOffer`]; never reaches a listener).",
    DownloadProgress = "onDownloadProgress" as "": "A held download received bytes (payload: [`EventPayload::Json`], [`crate::webview::DownloadProgress`]; never reaches a listener).",
    DownloadEnd = "onDownloadEnd" as "": "A platform's download ended (payload: [`EventPayload::Json`], [`crate::webview::DownloadEnd`]; never reaches a listener).",
    DetentChange = "onDetentChange": "The user moved an iOS sheet dialog to another of its `detents` (dragging it, its grabber, a scroll at its edge, a screen reader; payload: [`EventPayload::Json`], `{ detent }`, [`SheetDetent::change_payload`]).",
    FocusIn = "onFocusIn": "The keyboard focus came into the view: onto it or a view inside it, from outside (it entered `focus-within`; raised by the core). Moving between views inside it is no new coming in.",
    FocusOut = "onFocusOut": "The keyboard focus left the view: from it or a view inside it to one outside, or to none (it left `focus-within`; raised by the core).",
    TextDrop = "onTextDrop" as "": "Text dragged from another app or view was dropped on the view (payload: [`EventPayload::TextDrop`]): a Rust component's, such as `RichEditor`'s, which inserts it where it was let go (iOS, Android).",
    OpenAppSettings = "onOpenAppSettings" as "": "A [`Command::OpenAppSettings`] request finished (root only; payload: `id`, `opened`: whether the system opened the app's page in its settings; [`crate::mobile::open_app_settings`]; never reaches a listener).",
    BackProgress = "onBackProgress" as "": "A step of the system's back gesture that no modal takes, while the app listens (root only; Android 14 and later; payload: [`BackProgressEvent::payload`], `phase`, `progress` and `edge`).",
    ScrollIntent = "onScrollIntent": "The user requested scrolling before the offset changes (payload: `intent`: `\"start\"`, `\"end\"` or `\"scroll\"`, optional signed main-axis `delta` on macOS wheel and end-edge trackpad input; programmatic scrolling does not emit it).",
    FrameCapture = "onFrameCapture": "A [`Command::CaptureFrame`] request finished on a `<Video>` (payload: `request`, plus `uri`, `width`, `height` on success or `error` on failure).",
    FloatingCursor = "onFloatingCursor" as "": "The keyboard's trackpad (UIKit's floating cursor: the space bar held, two fingers on an iPad's keyboard) started, moved or ended on an input that listens, and leaves the input's own caret where it is: a Rust component that draws the caret itself, such as `RichEditor`, moves it (iOS 17 and later; payload: `phase`, `\"start\"`, `\"move\"` or `\"end\"`; `position`, but at the end, the trackpad's point in the input, which moves as the finger does).",
    Ready = "onReady": "A shader fill or effect drew its first frame for the current source (no payload; reported by the backend, once per source).",
    Prefetch = "onPrefetch": "Rows of a list came within a few rows past its render window, in the direction of travel (payload: `first`, `last`, the items newly in that lookahead; raised by the core).",
    TransitionStart = "onTransitionStart": "A page started to come in or go (pushed, popped, or a back gesture began; payload: [`crate::navigation::transition_payload`], `closing`).",
    TransitionEnd = "onTransitionEnd": "A page finished coming in or going (payload: [`crate::navigation::transition_payload`], `closing`).",
    GestureCancel = "onGestureCancel": "The user let go of a back gesture without popping the page, which stays (payload: [`crate::navigation::transition_payload`], `closing`: true).",
    DragEnter = "onDragEnter": "A drag the drop destination takes came over it (payload: [`EventPayload::Drag`]; raised by the core).",
    DragOver = "onDragOver": "A drag the drop destination takes moved over it, and as it came (payload: [`EventPayload::Drag`] with the pointer in it; raised by the core).",
    DragLeave = "onDragLeave": "A drag left the drop destination without dropping on it: it moved away, ended elsewhere or was cancelled (payload: [`EventPayload::Drag`]; raised by the core).",
    Drop = "onDrop": "A drag was let go over the view, a drop destination that takes it (payload: [`EventPayload::Drag`] with the pointer in it; raised by the core). Listening makes a view a drop destination.",
    ShareText = "onShareText": "Text another app shared to this app (root only; payload: `text`, `subject`, [`crate::share_text`]); the core keeps what came before the app listened ([`crate::element::next_open_text`]).",
    AuxClick = "onAuxClick": "A non-primary mouse button was pressed and released within the press slop without an existing action taking either transition, bubbling from the nearest live shared ancestor after `onMouseUp` (payload: [`EventPayload::AuxClick`]; desktops, the terminal and the web).",
    MediaSession = "onMediaSession" as "": "The user pressed a system media control (root only; payload: `action`, [`crate::media_session::ACTION`]).",
    TextInput = "onTextInput": "Text committed into a focused view that listens with `onTextInput`: an input method's result string, and the characters a key types directly (payload: `text`). Text inputs report edits as `onChangeText` instead. Raised only while the view holds the focus; nothing while it composes.",
    Binary = "onBinary": "A `<PluginSurface>` posted a raw binary frame (payload: [`EventPayload::Binary`], delivered as `Uint8Array`).",
    PointerLockChange = "onPointerLockChange": "Pointer lock state changed on this view (payload: `{ locked: boolean }`). Escape always releases pointer lock immediately.",
    PointerDelta = "onPointerDelta": "Relative pointer motion while pointer lock is active on this view (payload: `{ deltaX: number, deltaY: number }`).",
}

/// What an input holds, for the system's autofill and suggestions
/// (`autoComplete`, `textContentType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AutoFill {
    /// The platform decides.
    #[default]
    Default,
    /// No autofill.
    Off,
    /// Account name.
    Username,
    /// Existing password.
    Password,
    /// A password being chosen.
    NewPassword,
    /// A code from a text message or e-mail.
    OneTimeCode,
    /// E-mail address.
    Email,
    /// Phone number.
    Tel,
    /// Full name.
    Name,
    /// First name.
    GivenName,
    /// Last name.
    FamilyName,
    /// Middle name.
    MiddleName,
    /// Nickname.
    Nickname,
    /// Company.
    Organization,
    /// Street address, all lines.
    StreetAddress,
    /// First address line.
    AddressLine1,
    /// Second address line.
    AddressLine2,
    /// City.
    City,
    /// State or region.
    Region,
    /// Postal code.
    PostalCode,
    /// Country.
    Country,
    /// Credit card number.
    CreditCardNumber,
    /// Credit card expiry date.
    CreditCardExpiration,
    /// Credit card security code.
    CreditCardSecurityCode,
    /// Name on the credit card.
    CreditCardName,
    /// Web address.
    Url,
    /// Birth date.
    Birthdate,
}

impl AutoFill {
    /// Parses React Native's `autoComplete` values and iOS's
    /// `textContentType` names.
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "off" | "none" => Self::Off,
            "username" | "username-new" => Self::Username,
            "password" | "current-password" => Self::Password,
            "new-password" | "newPassword" | "password-new" => Self::NewPassword,
            "one-time-code" | "oneTimeCode" | "sms-otp" => Self::OneTimeCode,
            "email" | "emailAddress" => Self::Email,
            "tel" | "telephoneNumber" | "tel-national" | "tel-device" | "tel-country-code" => {
                Self::Tel
            }
            "name" | "name-full" => Self::Name,
            "given-name" | "givenName" | "name-given" => Self::GivenName,
            "family-name" | "familyName" | "name-family" => Self::FamilyName,
            "additional-name" | "middleName" | "name-middle" => Self::MiddleName,
            "nickname" => Self::Nickname,
            "organization" | "organizationName" => Self::Organization,
            "street-address" | "fullStreetAddress" | "postal-address" => Self::StreetAddress,
            "address-line1" | "streetAddressLine1" => Self::AddressLine1,
            "address-line2" | "streetAddressLine2" => Self::AddressLine2,
            "address-level2" | "addressCity" | "postal-address-locality" => Self::City,
            "address-level1" | "addressState" | "postal-address-region" => Self::Region,
            "postal-code" | "postalCode" => Self::PostalCode,
            "country" | "countryName" | "postal-address-country" => Self::Country,
            "cc-number" | "creditCardNumber" => Self::CreditCardNumber,
            "cc-exp" | "creditCardExpiration" | "cc-exp-month" | "cc-exp-year" => {
                Self::CreditCardExpiration
            }
            "cc-csc" | "creditCardSecurityCode" => Self::CreditCardSecurityCode,
            "cc-name" | "creditCardName" => Self::CreditCardName,
            "url" | "URL" => Self::Url,
            "birthdate-full" | "birthdate" | "birthdate-day" | "birthdate-month"
            | "birthdate-year" => Self::Birthdate,
            _ => return None,
        })
    }
}

/// The phase of a [`TouchEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchPhase {
    /// Fingers went down (the changed points).
    Start,
    /// Fingers moved.
    Move,
    /// Fingers lifted (the changed points).
    End,
    /// The system or a native gesture took the touches over.
    Cancel,
}

/// One finger of a [`TouchEvent`], in points.
#[derive(Debug, Clone, PartialEq)]
pub struct TouchPoint {
    /// Identifies the finger while it is down.
    pub id: u32,
    /// The view under the finger when it went down.
    pub target: NodeId,
    /// The views around `target` (it included) that listen to touches,
    /// innermost first.
    pub path: Vec<NodeId>,
    /// Position in the surface.
    pub page: Point<Points>,
    /// Position in `target`.
    pub location: Point<Points>,
    /// This finger is one the event is about (it went down, moved or
    /// lifted).
    pub changed: bool,
    /// What the pointer is: a finger, a pen, or the mouse, which desktops
    /// also report as a touch (what a held finger does, such as opening a
    /// context menu, a held mouse button does not).
    pub pointer_type: PointerType,
    /// How hard the pointer presses, from 0 to 1, as the DOM's
    /// `PointerEvent.pressure`: a device without pressure reports 0.5
    /// while it is down and 0 once it lifted.
    pub pressure: f32,
    /// The pen's tilt toward the right of the surface, in degrees from
    /// -90 to 90 (the DOM's `tiltX`); 0 for a finger, a mouse, or a pen
    /// that does not report it.
    pub tilt_x: f32,
    /// The pen's tilt toward the bottom of the surface, in degrees from
    /// -90 to 90 (the DOM's `tiltY`).
    pub tilt_y: f32,
    /// The samples the platform merged into this event, oldest first, as
    /// the DOM's `getCoalescedEvents()` without the last one: a pen moves
    /// at 120-240 Hz, and when a frame is slow the system hands over only
    /// its latest position (this point), with the ones before it here.
    /// Empty when nothing was merged, and for points that did not move.
    pub coalesced: Vec<CoalescedSample>,
    /// The pen is used with its eraser end (or the platform's eraser
    /// mode), as the DOM's eraser button (`buttons & 32`); `pointer_type`
    /// stays [`PointerType::Pen`].
    pub eraser: bool,
    /// The pen's barrel (side) button is held, as the DOM's `buttons & 2`
    /// for a pen.
    pub barrel: bool,
}

/// A pointer sample merged into a [`TouchPoint`] (its
/// [`coalesced`](TouchPoint::coalesced) list), in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoalescedSample {
    /// Position in the surface.
    pub page: Point<Points>,
    /// Position in the point's `target`.
    pub location: Point<Points>,
    /// How hard the pointer pressed, as [`TouchPoint::pressure`].
    pub pressure: f32,
    /// The pen's tilt, as [`TouchPoint::tilt_x`].
    pub tilt_x: f32,
    /// The pen's tilt, as [`TouchPoint::tilt_y`].
    pub tilt_y: f32,
    /// When the device took the sample, in the clock of
    /// [`TouchEvent::timestamp`].
    pub timestamp: f64,
}

impl TouchPoint {
    /// Appends a merged sample at `page` (surface points) to
    /// [`coalesced`](Self::coalesced), its `location` placed as this
    /// point's (the target's offset from the surface is the same).
    pub fn push_coalesced(
        &mut self,
        page: Point<Points>,
        pressure: f32,
        tilt_x: f32,
        tilt_y: f32,
        timestamp: f64,
    ) {
        let location = Point {
            x: Points(page.x.0 + self.location.x.0 - self.page.x.0),
            y: Points(page.y.0 + self.location.y.0 - self.page.y.0),
        };
        self.coalesced.push(CoalescedSample {
            page,
            location,
            pressure,
            tilt_x,
            tilt_y,
            timestamp,
        });
    }

    /// The pressure of a pointer without pressure sensing in a `phase`
    /// event, `changed` telling whether the point is the one the event is
    /// about: 0.5 while down, 0 once lifted (the DOM's default).
    pub fn default_pressure(phase: TouchPhase, changed: bool) -> f32 {
        if changed && matches!(phase, TouchPhase::End | TouchPhase::Cancel) {
            0.0
        } else {
            0.5
        }
    }
}

/// Where the mouse is over a view ([`EventKind::MouseEnter`],
/// [`EventKind::MouseMove`], [`EventKind::MouseLeave`]), and where a mouse
/// button was released ([`EventKind::MouseUp`]), in points, as GPUI's
/// `MouseMoveEvent`.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct MouseEvent {
    /// Position in the view, its transforms undone.
    pub position: Point<Points>,
    /// Position in the root view the view is in (the surface, or its
    /// modal), as touches' `page`.
    pub page_position: Point<Points>,
    /// The modifier keys held.
    pub modifiers: crate::keymap::Modifiers,
    /// The button held down, if any (a drag).
    pub pressed_button: Option<MouseButton>,
    /// The button that changed at this event: the released one on
    /// [`EventKind::MouseUp`], none on a move.
    pub button: Option<MouseButton>,
    /// What the pointer is: the mouse, or a pen over a tablet (on Android
    /// also a finger, for a hover the system reports with one).
    pub pointer_type: PointerType,
    /// How hard the pointer presses, from 0 to 1, as the DOM's
    /// `PointerEvent.pressure`: 0.5 with a button down and 0 without on a
    /// device that has no pressure.
    pub pressure: f32,
    /// The pen's tilt in degrees, as [`TouchPoint::tilt_x`].
    pub tilt_x: f32,
    /// The pen's tilt in degrees, as [`TouchPoint::tilt_y`].
    pub tilt_y: f32,
}

impl Default for MouseEvent {
    fn default() -> Self {
        Self {
            position: Point::default(),
            page_position: Point::default(),
            modifiers: Default::default(),
            pressed_button: None,
            button: None,
            pointer_type: PointerType::Mouse,
            pressure: 0.0,
            tilt_x: 0.0,
            tilt_y: 0.0,
        }
    }
}

impl MouseEvent {
    /// The event as reported by a pen (or a pressure-sensing touchpad):
    /// `pointer_type`, `pressure` from 0 to 1, and tilt in degrees.
    pub fn with_pointer(
        mut self,
        pointer_type: PointerType,
        pressure: f32,
        tilt_x: f32,
        tilt_y: f32,
    ) -> Self {
        self.pointer_type = pointer_type;
        self.pressure = pressure.clamp(0.0, 1.0);
        self.tilt_x = tilt_x;
        self.tilt_y = tilt_y;
        self
    }

    /// The mouse at `position` in the view and `page_position` in its root
    /// view, with `modifiers` held and `pressed_button` down.
    pub fn new(
        position: Point<Points>,
        page_position: Point<Points>,
        modifiers: crate::keymap::Modifiers,
        pressed_button: Option<MouseButton>,
    ) -> Self {
        Self {
            position,
            page_position,
            modifiers,
            pressed_button,
            button: None,
            pressure: if pressed_button.is_some() { 0.5 } else { 0.0 },
            ..Self::default()
        }
    }

    /// A mouse button released at `position` in the view and
    /// `page_position` in its root view, with `modifiers` held
    /// ([`EventKind::MouseUp`]).
    pub fn released(
        position: Point<Points>,
        page_position: Point<Points>,
        modifiers: crate::keymap::Modifiers,
        button: MouseButton,
    ) -> Self {
        Self {
            position,
            page_position,
            modifiers,
            pressed_button: None,
            button: Some(button),
            ..Self::default()
        }
    }
}

/// A touchpad pinch over a view ([`EventKind::Pinch`]), as GPUI's
/// `PinchEvent`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct PinchEvent {
    /// Position in the view, its transforms undone.
    pub position: Point<Points>,
    /// Position in the root view the view is in (the surface, or its
    /// modal), as touches' `page`.
    pub page_position: Point<Points>,
    /// How much the scale changed since the last event, as a fraction
    /// (0.1: 10 % bigger; negative: smaller), as GPUI's.
    pub delta: crate::geometry::Percentage,
    /// Where it is in the gesture.
    pub phase: PinchPhase,
    /// The modifier keys held.
    pub modifiers: crate::keymap::Modifiers,
}

impl PinchEvent {
    /// A pinch step of `delta` in `phase` at `position` in the view and
    /// `page_position` in its root view, with `modifiers` held.
    pub fn new(
        position: Point<Points>,
        page_position: Point<Points>,
        delta: crate::geometry::Percentage,
        phase: PinchPhase,
        modifiers: crate::keymap::Modifiers,
    ) -> Self {
        Self {
            position,
            page_position,
            delta,
            phase,
            modifiers,
        }
    }
}

/// Where a pinch is in its gesture ([`PinchEvent::phase`]), as a touch's
/// [`TouchPhase`] (TS: `"start"`, `"move"`, `"end"`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum PinchPhase {
    /// The fingers began pinching.
    Start,
    /// The fingers moved.
    #[default]
    Move,
    /// The fingers lifted, or the system cancelled the pinch.
    End,
}

impl PinchPhase {
    /// Its TS name.
    pub fn name(self) -> &'static str {
        match self {
            PinchPhase::Start => "start",
            PinchPhase::Move => "move",
            PinchPhase::End => "end",
        }
    }

    /// The phase named `name` (its TS name).
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "start" => PinchPhase::Start,
            "move" => PinchPhase::Move,
            "end" => PinchPhase::End,
            _ => return None,
        })
    }
}

/// A step of the system's back gesture that the app follows
/// ([`crate::element::on_back_progress`]; TS: `BackHandler.on("progress",
/// l)`), as AndroidX's `BackEventCompat`: Android 14 and later (predictive
/// back) report it while the finger moves ([`EventKind::BackProgress`]).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct BackProgressEvent {
    /// Where it is in the gesture.
    pub phase: BackPhase,
    /// How far the gesture went, from 0 to 1 (all the way), as the system
    /// reports it.
    pub progress: Percentage,
    /// The screen edge the swipe started at ([`PanEdge::Left`] or
    /// [`PanEdge::Right`]); none when the system names no edge.
    pub edge: Option<PanEdge>,
}

impl BackProgressEvent {
    /// A step in `phase` at `progress` (0 to 1) of a swipe from `edge`.
    pub fn new(phase: BackPhase, progress: Percentage, edge: Option<PanEdge>) -> Self {
        Self {
            phase,
            progress,
            edge,
        }
    }

    /// The payload of [`EventKind::BackProgress`] (`{ phase, progress,
    /// edge? }`, the object JS listeners get).
    pub fn payload(&self) -> EventPayload {
        let mut fields = vec![
            ("phase", PayloadValue::Str(self.phase.name().into())),
            ("progress", PayloadValue::Number(f64::from(self.progress.0))),
        ];
        let edge = match self.edge {
            Some(PanEdge::Left) => Some("left"),
            Some(PanEdge::Right) => Some("right"),
            _ => None,
        };
        if let Some(edge) = edge {
            fields.push(("edge", PayloadValue::Str(edge.into())));
        }
        EventPayload::Map(fields)
    }

    /// The step a [`Self::payload`] carries.
    pub(crate) fn from_payload(payload: &EventPayload) -> Option<Self> {
        let EventPayload::Map(fields) = payload else {
            return None;
        };
        let mut event = Self::default();
        let mut phase = None;
        for (key, value) in fields {
            match (*key, value) {
                ("phase", PayloadValue::Str(name)) => phase = BackPhase::from_name(name),
                ("progress", PayloadValue::Number(n)) => event.progress = Percentage(*n as f32),
                ("edge", PayloadValue::Str(edge)) => {
                    event.edge = match edge.as_str() {
                        "left" => Some(PanEdge::Left),
                        "right" => Some(PanEdge::Right),
                        _ => None,
                    }
                }
                _ => {}
            }
        }
        event.phase = phase?;
        Some(event)
    }
}

/// Where the back gesture is ([`BackProgressEvent::phase`]; TS: `"start"`,
/// `"move"`, `"end"`, `"cancel"`), as AndroidX's `OnBackPressedCallback`'s
/// started, progressed, pressed and cancelled.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum BackPhase {
    /// The finger started the gesture.
    Start,
    /// The finger moved.
    #[default]
    Move,
    /// The finger let go and the gesture goes back: the back press
    /// follows.
    End,
    /// The finger let go without going back, or the system cancelled the
    /// gesture.
    Cancel,
}

impl BackPhase {
    /// Its TS name.
    pub fn name(self) -> &'static str {
        match self {
            BackPhase::Start => "start",
            BackPhase::Move => "move",
            BackPhase::End => "end",
            BackPhase::Cancel => "cancel",
        }
    }

    /// The phase named `name` (its TS name).
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "start" => BackPhase::Start,
            "move" => BackPhase::Move,
            "end" => BackPhase::End,
            "cancel" => BackPhase::Cancel,
            _ => return None,
        })
    }
}

/// A mouse button, as GPUI's `MouseButton` (TS: `"left"`, `"right"`,
/// `"middle"`, `"back"`, `"forward"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseButton {
    /// The primary button.
    Left,
    /// The secondary button.
    Right,
    /// The middle button (the wheel).
    Middle,
    /// The back button (the DOM's button 3).
    Back,
    /// The forward button (the DOM's button 4).
    Forward,
}

impl MouseButton {
    /// Its TS name.
    pub fn name(self) -> &'static str {
        match self {
            MouseButton::Left => "left",
            MouseButton::Right => "right",
            MouseButton::Middle => "middle",
            MouseButton::Back => "back",
            MouseButton::Forward => "forward",
        }
    }
}

/// A non-primary mouse button reported by [`EventKind::AuxClick`] (TS:
/// `"right"`, `"middle"`, `"back"`, `"forward"`, or `"other"` with
/// `nativeButton`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AuxClickButton {
    /// The secondary button.
    Right,
    /// The middle button (the wheel).
    Middle,
    /// The back button (the DOM's button 3).
    Back,
    /// The forward button (the DOM's button 4).
    Forward,
    /// A platform button beyond the five named buttons, with the platform's
    /// native button number.
    Other(u32),
}

impl AuxClickButton {
    /// Its TS `button` name.
    pub const fn name(self) -> &'static str {
        match self {
            AuxClickButton::Right => "right",
            AuxClickButton::Middle => "middle",
            AuxClickButton::Back => "back",
            AuxClickButton::Forward => "forward",
            AuxClickButton::Other(_) => "other",
        }
    }

    /// Its platform button number when [`AuxClickButton::Other`]; `None` for
    /// the named buttons, whose TS payload omits `nativeButton`.
    pub const fn native_button(self) -> Option<u32> {
        match self {
            AuxClickButton::Other(n) => Some(n),
            _ => None,
        }
    }

    /// Converts a non-primary [`MouseButton`]; `None` for
    /// [`MouseButton::Left`], which never triggers `onAuxClick`.
    pub const fn from_mouse_button(button: MouseButton) -> Option<Self> {
        match button {
            MouseButton::Left => None,
            MouseButton::Right => Some(AuxClickButton::Right),
            MouseButton::Middle => Some(AuxClickButton::Middle),
            MouseButton::Back => Some(AuxClickButton::Back),
            MouseButton::Forward => Some(AuxClickButton::Forward),
        }
    }
}

/// A non-primary mouse button click ([`EventKind::AuxClick`]), in points, as
/// the DOM's `auxclick`.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct AuxClickEvent {
    /// Position in the view, its transforms undone.
    pub position: Point<Points>,
    /// Position in the root view the view is in (the surface, or its modal),
    /// as touches' `page`.
    pub page_position: Point<Points>,
    /// The modifier keys held at release.
    pub modifiers: crate::keymap::Modifiers,
    /// Which non-primary button clicked.
    pub button: AuxClickButton,
    /// Release sequence id and original pressed view, checked by the core after
    /// preceding `onMouseUp` handlers commit so removing the pressed view
    /// during `onMouseUp` cancels `onAuxClick`.
    #[doc(hidden)]
    pub press_target: Option<(u64, NodeId)>,
}

impl Default for AuxClickEvent {
    fn default() -> Self {
        Self {
            position: Point::default(),
            page_position: Point::default(),
            modifiers: Default::default(),
            button: AuxClickButton::Middle,
            press_target: None,
        }
    }
}

impl AuxClickEvent {
    /// A non-primary `button` click at `position` in the view and
    /// `page_position` in its root view, with `modifiers` held.
    pub fn new(
        position: Point<Points>,
        page_position: Point<Points>,
        modifiers: crate::keymap::Modifiers,
        button: AuxClickButton,
    ) -> Self {
        Self {
            position,
            page_position,
            modifiers,
            button,
            press_target: None,
        }
    }

    /// Tags this event with the release `sequence` and original `target` view
    /// so the core can drop the sequence if `onMouseUp` removed `target`.
    #[doc(hidden)]
    pub const fn with_press_target(mut self, sequence: u64, target: NodeId) -> Self {
        self.press_target = Some((sequence, target));
        self
    }
}

/// Where the pointer was at a press ([`EventKind::Press`],
/// [`EventKind::LongPress`], [`EventKind::PressDown`],
/// [`EventKind::PressUp`]), with the modifier keys and the click count, on
/// backends that know it, in points.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PressEvent {
    /// Position in the pressed view, its transforms undone (for a pressed
    /// span of a text, in that text's view).
    pub position: Point<Points>,
    /// Position in the root view the view is in (the surface, or its
    /// modal), as touches' `page`.
    pub page_position: Point<Points>,
    /// The modifier keys held when the press began.
    pub modifiers: crate::keymap::Modifiers,
    /// Consecutive clicks at the same place: 1 for a click, 2 for a
    /// double click, ...; 0 when not from a pointer (a keyboard or
    /// assistive technology activation), as the DOM's `detail`.
    pub clicks: u32,
}

/// Where a context menu was asked for ([`EventKind::ContextMenu`]), in
/// points.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct ContextMenuEvent {
    /// Position in the view, its transforms undone: the pointer's, or, when
    /// no pointer asked ([`ContextMenuEvent::pointer_type`] is `None`), the
    /// view's bottom-start corner ([`crate::input::context_menu_anchor`]).
    pub position: Point<Points>,
    /// Position in the root view the view is in (the surface, or its
    /// modal): where `Menu.popup` opens a menu.
    pub page_position: Point<Points>,
    /// The modifier keys held.
    pub modifiers: crate::keymap::Modifiers,
    /// The pointer that asked for the menu (the DOM's `pointerType`), or
    /// `None` when none did: the keyboard (Shift+F10, the Menu key) or an
    /// assistive technology's "show menu" action, which a menu answers
    /// with the keyboard focus on its first item.
    pub pointer_type: Option<PointerType>,
}

impl ContextMenuEvent {
    /// A context menu asked for at `position` in the view and
    /// `page_position` in its root view, with `modifiers` held, by
    /// `pointer_type` (`None`: the keyboard or an assistive technology).
    pub fn new(
        position: Point<Points>,
        page_position: Point<Points>,
        modifiers: crate::keymap::Modifiers,
        pointer_type: Option<PointerType>,
    ) -> Self {
        Self {
            position,
            page_position,
            modifiers,
            pointer_type,
        }
    }
}

/// How far a wheel scrolled ([`WheelEvent::delta`]), as GPUI's
/// `ScrollDelta`: positive `y` scrolls toward the end (down), positive `x`
/// toward the right, as the DOM's `WheelEvent`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WheelDelta {
    /// Points, from a precise device (a touchpad, a Magic Mouse; AppKit's
    /// `hasPreciseScrollingDeltas`, the DOM's `DOM_DELTA_PIXEL`).
    Points(Point<Points>),
    /// Lines (notches) of a mouse wheel, the DOM's `DOM_DELTA_LINE`.
    Lines(Point<f32>),
}

impl Default for WheelDelta {
    fn default() -> Self {
        WheelDelta::Points(Point::default())
    }
}

impl WheelDelta {
    /// The delta in points, a line being `line_height` points (GPUI's
    /// `ScrollDelta::pixel_delta`).
    pub fn points(self, line_height: Points) -> Point<Points> {
        match self {
            WheelDelta::Points(p) => p,
            WheelDelta::Lines(l) => Point {
                x: Points(l.x * line_height.0),
                y: Points(l.y * line_height.0),
            },
        }
    }

    /// Whether the delta is in precise points rather than lines.
    pub fn precise(self) -> bool {
        matches!(self, WheelDelta::Points(_))
    }

    /// Its TS `deltaMode`: `"points"` or `"lines"`.
    pub fn mode_name(self) -> &'static str {
        match self {
            WheelDelta::Points(_) => "points",
            WheelDelta::Lines(_) => "lines",
        }
    }

    /// Its raw `(x, y)`, in its own unit.
    pub fn xy(self) -> (f32, f32) {
        match self {
            WheelDelta::Points(p) => (p.x.0, p.y.0),
            WheelDelta::Lines(l) => (l.x, l.y),
        }
    }
}

/// A wheel over a view ([`EventKind::Wheel`]), in points, as GPUI's
/// `ScrollWheelEvent`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct WheelEvent {
    /// Position in the view, its transforms undone.
    pub position: Point<Points>,
    /// Position in the root view the view is in (the surface, or its
    /// modal), as touches' `page`.
    pub page_position: Point<Points>,
    /// How far it scrolled, in lines or points.
    pub delta: WheelDelta,
    /// The modifier keys held (Control + wheel zooms by convention).
    pub modifiers: crate::keymap::Modifiers,
}

impl WheelEvent {
    /// A wheel by `delta` at `position` in the view and `page_position` in
    /// its root view, with `modifiers` held.
    pub fn new(
        position: Point<Points>,
        page_position: Point<Points>,
        delta: WheelDelta,
        modifiers: crate::keymap::Modifiers,
    ) -> Self {
        Self {
            position,
            page_position,
            delta,
            modifiers,
        }
    }
}

/// The kind of pointer behind an event, as the DOM's `pointerType` (TS:
/// `"mouse"`, `"pen"`, `"touch"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PointerType {
    /// A mouse or a touchpad.
    Mouse,
    /// A pen or stylus.
    Pen,
    /// A finger on a touch screen.
    Touch,
}

impl PointerType {
    /// Its TS name.
    pub fn name(self) -> &'static str {
        match self {
            PointerType::Mouse => "mouse",
            PointerType::Pen => "pen",
            PointerType::Touch => "touch",
        }
    }

    /// The pointer type of TS name `name` (the DOM's `pointerType`), or
    /// `None` for one NSH does not know and for the DOM's `""` (no
    /// pointer).
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "mouse" => PointerType::Mouse,
            "pen" => PointerType::Pen,
            "touch" => PointerType::Touch,
            _ => return None,
        })
    }
}

/// Touches for the JS responder system.
#[derive(Debug, Clone, PartialEq)]
pub struct TouchEvent {
    /// What happened.
    pub phase: TouchPhase,
    /// Milliseconds since an arbitrary origin.
    pub timestamp: f64,
    /// The fingers down during the event (with those that lifted).
    pub points: Vec<TouchPoint>,
    /// A view around the fingers whose `panActivation` the platform
    /// activated with this event: it becomes the responder.
    pub activated: Option<NodeId>,
    /// The modifier keys held when the changed pointer went down, as a
    /// press's [`PressEvent::modifiers`] (none for a finger on a touch
    /// screen).
    pub modifiers: crate::keymap::Modifiers,
}

/// What the user pasted into an input ([`EventKind::Paste`]): what the
/// clipboard held when the user pasted, which the platform read then (the
/// app never reads the clipboard for it).
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct PasteEvent {
    /// The plain text, empty when it held none.
    pub text: String,
    /// The same content as HTML (`text/html`), empty when the clipboard
    /// held none: what a browser, an office suite or a rich text editor
    /// copied, with its formatting.
    pub html: String,
    /// Files with their bytes: images (a screenshot, an image copied from a
    /// page or an app), in the platform's order.
    pub files: Vec<PastedFile>,
    /// Files larger than the input's `pasteMaxSize`, whose bytes were not
    /// read: each with its name, type and size ([`PastedFile::len`]) only,
    /// in the platform's order.
    pub too_large: Vec<PastedFile>,
    /// Absolute `file:` URLs of local files copied in a file manager, in the
    /// platform's order (as [`EventPayload::FileDrop`]'s).
    pub uris: Vec<String>,
}

/// Text dropped on a view ([`EventKind::TextDrop`]).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct TextDrop {
    /// The plain text, empty when the drag held none.
    pub text: String,
    /// The same content as HTML, empty when the drag held none.
    pub html: String,
    /// The drop point in the window's coordinates.
    pub page_position: Point<Points>,
}

impl TextDrop {
    /// A drop of `text` (and `html`) at `page_position`.
    pub fn new(text: String, html: String, page_position: Point<Points>) -> Self {
        TextDrop {
            text,
            html,
            page_position,
        }
    }
}

impl EventPayload {
    /// An `onPaste` payload of fields (`text`; a reported paste with no
    /// payload is an empty one) made a [`EventPayload::Paste`], as handlers
    /// read it (`files` and `uris` always there).
    pub fn into_paste(self) -> EventPayload {
        match self {
            EventPayload::Map(fields) => {
                let mut paste = PasteEvent::default();
                for (key, value) in fields {
                    match (key, value) {
                        ("text", PayloadValue::Str(text)) => paste.text = text,
                        ("html", PayloadValue::Str(html)) => paste.html = html,
                        _ => {}
                    }
                }
                EventPayload::Paste(Box::new(paste))
            }
            EventPayload::None => EventPayload::Paste(Box::default()),
            payload => payload,
        }
    }
}

impl PasteEvent {
    /// A paste of `text`, with no files.
    pub fn new(text: impl Into<String>) -> PasteEvent {
        PasteEvent {
            text: text.into(),
            ..PasteEvent::default()
        }
    }

    /// Whether it holds nothing.
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
            && self.html.is_empty()
            && self.files.is_empty()
            && self.too_large.is_empty()
            && self.uris.is_empty()
    }

    /// Moves the files larger than `max_size` bytes to
    /// [`Self::too_large`], without their bytes.
    pub(crate) fn limit_files(&mut self, max_size: u64) {
        if self.files.iter().all(|file| file.len <= max_size) {
            return;
        }
        let (read, over): (Vec<_>, Vec<_>) = std::mem::take(&mut self.files)
            .into_iter()
            .partition(|file| file.len <= max_size);
        self.files = read;
        self.too_large.extend(
            over.into_iter()
                .map(|file| PastedFile::too_large(file.name, file.mime, file.len)),
        );
    }
}

/// A file pasted with its bytes ([`PasteEvent::files`]): JS gets a `File`.
/// One too large to read ([`PasteEvent::too_large`]) has no bytes.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct PastedFile {
    /// Its name (`image.png` for an image without one).
    pub name: String,
    /// Its MIME type (`image/png`).
    pub mime: String,
    /// Its bytes.
    pub data: crate::ImageData,
    /// Its size in bytes: its bytes' length, or for one not read, the size
    /// its platform gave.
    pub len: u64,
}

impl PartialEq for PastedFile {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.mime == other.mime
            && self.len == other.len
            && self.data.bytes() == other.data.bytes()
    }
}

impl PastedFile {
    /// A file named `name` of type `mime` holding `data`.
    pub fn new(
        name: impl Into<String>,
        mime: impl Into<String>,
        data: impl Into<crate::ImageData>,
    ) -> PastedFile {
        let data = data.into();
        PastedFile {
            name: name.into(),
            mime: mime.into(),
            len: data.len() as u64,
            data,
        }
    }

    /// The file `name` of type `mime` and `len` bytes, too large to read
    /// ([`PasteEvent::too_large`]): no bytes.
    pub fn too_large(name: impl Into<String>, mime: impl Into<String>, len: u64) -> PastedFile {
        PastedFile {
            name: name.into(),
            mime: mime.into(),
            data: Default::default(),
            len,
        }
    }

    /// An image of encoded `data` (PNG, JPEG, GIF, WebP, HEIC, TIFF, BMP;
    /// PNG when unknown), named `image.<extension>`.
    pub fn image(data: impl Into<crate::ImageData>) -> PastedFile {
        let data = data.into();
        let (mime, extension) = image_type(&data);
        PastedFile::new(format!("image.{extension}"), mime, data)
    }
}

/// The MIME type and file extension of encoded image `data`.
fn image_type(data: &[u8]) -> (&'static str, &'static str) {
    match data {
        [0xFF, 0xD8, 0xFF, ..] => ("image/jpeg", "jpg"),
        [b'G', b'I', b'F', b'8', ..] => ("image/gif", "gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => ("image/webp", "webp"),
        [
            _,
            _,
            _,
            _,
            b'f',
            b't',
            b'y',
            b'p',
            b'h',
            b'e',
            b'i',
            b'c' | b'x',
            ..,
        ] => ("image/heic", "heic"),
        [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] => ("image/tiff", "tiff"),
        [b'B', b'M', ..] => ("image/bmp", "bmp"),
        _ => ("image/png", "png"),
    }
}

// Every kind has a bit of [`EventMask`].
const _: () = assert!(EventKind::ALL.len() <= 128, "EventMask has 128 bits");

/// A set of [`EventKind`]s: one bit per kind, room for 128. Two words, not
/// a `u128`: views keep it in Objective-C ivars, which take no 16-byte
/// alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EventMask([u64; 2]);

impl std::ops::BitOr for EventMask {
    type Output = EventMask;

    #[inline]
    fn bitor(self, other: EventMask) -> EventMask {
        EventMask([self.0[0] | other.0[0], self.0[1] | other.0[1]])
    }
}

impl EventMask {
    /// Returns true if `event` is in the set.
    #[inline]
    pub const fn contains(self, event: EventKind) -> bool {
        let k = event as usize;
        self.0[k / 64] & (1 << (k % 64)) != 0
    }

    /// The raw bit set, indexed by `EventKind as u8`.
    #[inline]
    pub const fn bits(self) -> u128 {
        self.0[0] as u128 | (self.0[1] as u128) << 64
    }

    /// Adds or removes `event`.
    #[inline]
    pub fn set(&mut self, event: EventKind, enabled: bool) {
        let k = event as usize;
        if enabled {
            self.0[k / 64] |= 1 << (k % 64);
        } else {
            self.0[k / 64] &= !(1 << (k % 64));
        }
    }

    /// Returns true if no event is set.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0[0] == 0 && self.0[1] == 0
    }
}

/// A value in an event payload.
#[derive(Debug, Clone, PartialEq)]
pub enum PayloadValue {
    /// A number.
    Number(f64),
    /// A boolean.
    Bool(bool),
    /// A string.
    Str(String),
    /// `null`.
    Null,
    /// A position (`{ x, y }`).
    Point(Point<Points>),
    /// An extent (`{ width, height }`).
    Size(Size<Points>),
    /// A position and an extent (`{ origin, size }`).
    Bounds(Bounds<Points>),
}

/// Files dragged in with their contents, or web links beside local files
/// ([`EventPayload::FileContents`]).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct FileContents {
    /// The regular files, in the drag's order: read ones with their bytes,
    /// ones over the limit `tooLarge`; on drag entry, none are read yet.
    pub files: Vec<crate::picker::PickedFile>,
    /// The MIME type of each offered item other than the local files of
    /// `uris`, as the platform reports them. Items that deliver no file (a
    /// directory) keep their slot, so read a delivered file's type from the
    /// file itself.
    pub mime_types: Vec<String>,
    /// Where the files were let go, in the window's coordinates.
    pub page_position: Option<Point<Points>>,
    /// Local files' absolute `file:` URLs the same drag offers by path, as
    /// [`EventPayload::FileDrop`]'s.
    pub uris: Vec<String>,
    /// The `http:` and `https:` links the drag offers, in its order
    /// ([`crate::platform::web_link`] passed each).
    pub links: Vec<String>,
}

impl FileContents {
    /// Contents of `files`, typed `mime_types`, let go at `page_position`.
    pub fn new(
        files: Vec<crate::picker::PickedFile>,
        mime_types: Vec<String>,
        page_position: Option<Point<Points>>,
    ) -> Self {
        Self {
            files,
            mime_types,
            page_position,
            ..Self::default()
        }
    }

    /// These contents beside the local files `uris` name.
    pub fn with_uris(mut self, uris: Vec<String>) -> Self {
        self.uris = uris;
        self
    }

    /// These contents with the web `links` the drag offers.
    pub fn with_links(mut self, links: Vec<String>) -> Self {
        self.links = links;
        self
    }
}

/// Data delivered with an event.
#[derive(Debug, Clone, PartialEq)]
pub enum EventPayload {
    /// No data.
    None,
    /// A single value handed to the handler as is (`onValueChange(value)`).
    Value(PayloadValue),
    /// An object with named fields.
    Map(Vec<(&'static str, PayloadValue)>),
    /// A frame relative to the parent (`onLayout`).
    Layout(Bounds<Points>),
    /// A drag: translation since the start and velocity (points / second).
    Pan {
        /// Where the finger went down, in the surface.
        origin: Point<Points>,
        /// The translation.
        translation: Point<Points>,
        /// Horizontal velocity.
        velocity_x: f32,
        /// Vertical velocity.
        velocity_y: f32,
        /// The `pan.x` value now (`None` without one).
        value_x: Option<Points>,
        /// The `pan.y` value now.
        value_y: Option<Points>,
    },
    /// A system-cancelled drag, with the same last values as `Pan`.
    PanCancelled {
        /// Where the finger went down, in the surface.
        origin: Point<Points>,
        /// The translation.
        translation: Point<Points>,
        /// Horizontal velocity.
        velocity_x: f32,
        /// Vertical velocity.
        velocity_y: f32,
        /// The `pan.x` value now (`None` without one).
        value_x: Option<Points>,
        /// The `pan.y` value now.
        value_y: Option<Points>,
    },
    /// A scroll position: the content offset.
    Scroll(Point<Points>),
    /// A loaded image's source size in pixels (before downsampling).
    Image(Size<DevicePixels>),
    /// An error message.
    Error {
        /// The message.
        message: String,
    },
    /// The text of an input after an edit.
    Text {
        /// The whole text.
        text: String,
        /// Number of edits the input has reported so far. A value set by JS
        /// based on an older edit is stale and must not overwrite newer
        /// typing.
        count: u32,
    },
    /// Touches (`onTouch`).
    Touch(Box<TouchEvent>),
    /// The mouse over a view (`onMouseEnter`, `onMouseMove`,
    /// `onMouseLeave`) or a button released over it (`onMouseUp`, its
    /// `button` naming the released one).
    Mouse(MouseEvent),
    /// A non-primary mouse button click (`onAuxClick`).
    AuxClick(AuxClickEvent),
    /// A context menu asked for over a view (`onContextMenu`).
    ContextMenu(ContextMenuEvent),
    /// A wheel over a view (`onWheel`).
    Wheel(WheelEvent),
    /// A touchpad pinch over a view (`onPinch`).
    Pinch(PinchEvent),
    /// A hardware key transition on a focused Rust view.
    Key(crate::KeyEvent),
    /// Where the pointer was at a press (`onPress`, `onLongPress`,
    /// `onPressDown`, `onPressUp`), with the modifier keys and the click
    /// count, on backends that know it.
    Press(PressEvent),
    /// Local file URLs offered on drag entry or dropped by the user, in the platform's order.
    FileDrop(Vec<String>),
    /// [`Self::FileDrop`] with where the files were let go, in the
    /// window's coordinates, from backends that know it.
    FileDropAt {
        /// The files' URLs, as [`Self::FileDrop`]'s.
        uris: Vec<String>,
        /// The drop point in the window's coordinates.
        page_position: Point<Points>,
    },
    /// Files a drag offers or drops where the platform hands over their
    /// contents rather than local paths (the Web), or a drag that carries
    /// web links (`links`, beside any local `uris`): `files` in the drag's
    /// order, unread on drag entry (types only), and where they were let
    /// go. Boxed, as [`Self::Paste`], to keep every payload small.
    FileContents(Box<FileContents>),
    /// What the user pasted into an input.
    Paste(Box<PasteEvent>),
    /// Text dropped on a view ([`EventKind::TextDrop`]); boxed, as
    /// [`Self::Paste`], to keep every payload small.
    TextDrop(Box<TextDrop>),
    /// A drag inside the app ([`EventKind::DragEnter`] to
    /// [`EventKind::Drop`]); boxed, as [`Self::Paste`], to keep every
    /// payload small.
    Drag(Box<crate::drag::DragEvent>),
    /// The lines of a text block.
    TextLayout(Vec<crate::text::TextLine>),
    /// The files the user picked ([`EventKind::Pick`]), with their bytes.
    Picked {
        /// The request ([`Command::PickImages`], [`Command::PickFiles`]).
        id: u32,
        /// The files, in the order picked; none when cancelled.
        files: Vec<crate::picker::PickedFile>,
    },
    /// What a sound or a player reported ([`EventKind::Audio`],
    /// [`crate::audio`]).
    Audio {
        /// The sound or player ([`crate::audio::AudioCommand::id`]).
        id: u32,
        /// What it reported.
        event: crate::audio::AudioEvent,
    },
    /// What a window of the app's own reported ([`EventKind::Window`]).
    Window(Box<crate::desktop::WindowEvent>),
    /// The answer to a [`Command::FileRequest`] ([`EventKind::FileRequest`],
    /// [`crate::file_dialog`]).
    FileRequest {
        /// The request.
        id: u32,
        /// The paths picked, the path chosen to save to or where a trashed
        /// item went; none when cancelled, failed or not known.
        paths: Vec<std::path::PathBuf>,
        /// Why the request failed; `None` when it was carried out (or the
        /// dialog cancelled).
        error: Option<String>,
    },
    /// The image a [`Command::RenderCanvas`] made, or why it failed
    /// ([`crate::canvas::render`]).
    CanvasImage {
        /// The request.
        id: u32,
        /// The encoded image, or why there is none.
        result: Result<Vec<u8>, crate::canvas::render::RenderFailure>,
    },
    /// An event of a registered native component: its name and data (any
    /// JSON value), handed to JS as `{ name, data }`.
    Native {
        /// The event (`regionChange`).
        name: Arc<str>,
        /// Its data.
        data: crate::JsonValue,
    },
    /// A JSON value handed to JS as it is ([`EventKind::Host`]).
    Json(crate::JsonValue),
    /// Raw bytes handed directly to JS as a `Uint8Array` without JSON encoding.
    Binary(Vec<u8>),
}

impl EventPayload {
    /// An input's `onCaretMove`: the caret's `bounds` in the input's
    /// coordinates (its border box, the input's own scrolling applied), as
    /// the platforms report it. The core adds `pageBounds`
    /// ([`crate::Core::locate_caret`]).
    pub fn caret(bounds: Bounds<Points>) -> EventPayload {
        EventPayload::Map(vec![("bounds", PayloadValue::Bounds(bounds))])
    }
}

impl TouchEvent {
    /// Folds a later move into this pending one: the later positions,
    /// changed if either moved them, and either's activated pan. A point
    /// this one moved keeps its samples: they go before the later ones in
    /// [`TouchPoint::coalesced`], with this event's own position.
    pub fn merge_move(&mut self, later: TouchEvent) {
        let mut later = later;
        for p in &mut later.points {
            if let Some(old) = self.points.iter_mut().find(|o| o.id == p.id) {
                p.changed |= old.changed;
                if old.changed {
                    let mut samples = std::mem::take(&mut old.coalesced);
                    samples.push(CoalescedSample {
                        page: old.page,
                        location: old.location,
                        pressure: old.pressure,
                        tilt_x: old.tilt_x,
                        tilt_y: old.tilt_y,
                        timestamp: self.timestamp,
                    });
                    samples.append(&mut p.coalesced);
                    p.coalesced = samples;
                }
            }
        }
        later.activated = later.activated.or(self.activated);
        *self = later;
    }
}

/// How an image fits its box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum ResizeMode {
    /// Fill the box, cropping (default).
    #[default]
    Cover,
    /// Fit inside the box, letterboxing.
    Contain,
    /// Stretch to the box.
    Stretch,
    /// Center at natural size, cropped where larger than the box (CSS's
    /// `object-fit: none`).
    Center,
    /// Center at natural size, shrunk to fit the box where larger (CSS's
    /// `object-fit: scale-down`, React Native's `center`).
    #[prop(rename = "scale-down")]
    ScaleDown,
}

impl ResizeMode {
    /// Where content of `natural` size goes in a box of `size`: scaled as
    /// the mode scales it (`Center` keeps the natural size, as CSS's
    /// `none`; `ScaleDown` shrinks content larger than the box, as CSS's
    /// `scale-down`), then placed at `position`. The rectangle
    /// may reach outside the box (a covering image), which crops it.
    /// Content without a size fills the box.
    pub fn fit(
        self,
        natural: Size<Points>,
        size: Size<Points>,
        position: crate::style::ObjectPosition,
    ) -> Bounds<Points> {
        let (nw, nh) = (natural.width.0, natural.height.0);
        if nw <= 0.0 || nh <= 0.0 || self == ResizeMode::Stretch {
            return Bounds {
                origin: Point::default(),
                size,
            };
        }
        let contain = (size.width.0 / nw).min(size.height.0 / nh);
        let scale = match self {
            ResizeMode::Cover => (size.width.0 / nw).max(size.height.0 / nh),
            ResizeMode::Contain => contain,
            ResizeMode::Center => 1.0,
            ResizeMode::ScaleDown => contain.min(1.0),
            ResizeMode::Stretch => 1.0,
        };
        let content = Size {
            width: Points(nw * scale),
            height: Points(nh * scale),
        };
        Bounds {
            origin: position.place(size, content),
            size: content,
        }
    }
}

/// An image source.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ImageSource {
    /// `https://…`, `asset:/path` (bundled file), a file path, a `data:` URI
    /// or a `blob:` URL (`URL.createObjectURL`). A source with [`Self::data`]
    /// goes by a short key instead of a `data:` URI ([`crate::image`]).
    pub uri: Arc<str>,
    /// Natural size in points, when known up front (bundled assets): used
    /// as the intrinsic layout size.
    pub size: Option<Size<Points>>,
    /// The pixel densities a bundled asset ships in (`a.png`,
    /// `a@2x.png`, ...): the core mounts the one for the screen's pixel
    /// ratio. Empty for a single file.
    pub scales: ImageScales,
    /// The image's bytes when they are in memory (a `data:` URI's, the
    /// blob of a `blob:` URL): the platforms decode these instead of
    /// loading [`Self::uri`], which stays the cache key.
    pub data: Option<crate::image::ImageData>,
}

impl ImageSource {
    /// This source with its bytes in hand when its URI holds them: a
    /// `data:` URI decoded (once, when the source is set) and named by a
    /// short key. Other sources stay as they are. A `data:` URI that does
    /// not decode becomes an empty one (the platforms then report the
    /// error): left as it is, an app could write another image's key
    /// (`data:<type>;nsh-key=<digest>`, which has no comma) and ask the
    /// process-wide caches whether some surface shows those bytes.
    #[must_use]
    pub fn inline(self) -> ImageSource {
        if self.data.is_some() || !self.uri.starts_with("data:") {
            return self;
        }
        match crate::image::decode_data_uri(&self.uri) {
            Ok((mime, bytes)) => {
                let mime = mime.to_owned();
                self.with_bytes(&mime, bytes.into())
            }
            Err(_) => ImageSource {
                uri: "data:,".into(),
                ..self
            },
        }
    }

    /// Its natural size in points: [`Self::size`], else, for bytes in
    /// hand (a `data:` URI, a blob), the size their header gives, one
    /// pixel a point. A URL's size is known only once it loads.
    pub fn natural_size(&self) -> Option<Size<Points>> {
        self.size.or_else(|| {
            let data = self.data.as_ref()?;
            crate::image::Natural::of(data.bytes()).map(|n| n.points(1.0))
        })
    }

    /// This source showing `data`, of media type `mime` (a blob's bytes),
    /// named by a digest of the bytes: equal images share their loads and
    /// cache entries, whatever URL named them.
    #[must_use]
    pub fn with_bytes(self, mime: &str, data: crate::image::ImageData) -> ImageSource {
        ImageSource {
            uri: crate::image::data_key(mime, &data).into(),
            data: Some(data),
            ..self
        }
    }

    /// The URI to load at `pixel_ratio` device pixels per point: the
    /// variant [`ImageScales::pick`] chooses (`asset:/a.png` at 2 →
    /// `asset:/a@2x.png`), or [`Self::uri`] itself when there are no
    /// scales, the pick is the 1x file or the URI is not a plain
    /// `asset:/` path.
    pub(crate) fn uri_for(&self, pixel_ratio: f32) -> Arc<str> {
        match self.variant(pixel_ratio) {
            Some(scale) => variant_uri(&self.uri, scale).into(),
            None => self.uri.clone(),
        }
    }

    /// This source for a screen of `pixel_ratio` device pixels per point:
    /// the [`Self::uri_for`] the core picks for what it mounts, for what
    /// goes around it (a menu item's icon).
    #[must_use]
    pub fn at_pixel_ratio(&self, pixel_ratio: f32) -> ImageSource {
        ImageSource {
            uri: self.uri_for(pixel_ratio),
            ..self.clone()
        }
    }

    /// The scale of the variant loaded at `pixel_ratio`, when it is not
    /// [`Self::uri`] itself. A query or a fragment is no part of a file
    /// name the bundler wrote, so such a URI is loaded as it is.
    pub(crate) fn variant(&self, pixel_ratio: f32) -> Option<f32> {
        if self.scales.is_empty()
            || !self.uri.starts_with("asset:/")
            || self.uri.contains(['?', '#'])
        {
            return None;
        }
        self.scales.pick(pixel_ratio).filter(|s| *s != 1.0)
    }

    /// This source as the platform loads it at `pixel_ratio`: the chosen
    /// variant's URI, the same size in points and no scales.
    pub(crate) fn resolved(&self, pixel_ratio: f32) -> ImageSource {
        ImageSource {
            uri: self.uri_for(pixel_ratio),
            size: self.size,
            scales: ImageScales::NONE,
            data: self.data.clone(),
        }
    }
}

/// `asset:/dir/a.png` at 2 → `asset:/dir/a@2x.png` (`@1.5x` at 1.5).
fn variant_uri(uri: &str, scale: f32) -> String {
    let name = uri.rfind('/').map_or(0, |i| i + 1);
    let (stem, ext) = match uri[name..].rfind('.') {
        Some(dot) if dot > 0 => uri.split_at(name + dot),
        _ => (uri, ""),
    };
    format!("{stem}@{scale}x{ext}")
}

/// The pixel densities an image asset can ship in, as the file name
/// suffix says (`@1.5x` ... `@4x`; the file without a suffix is 1x). The
/// bundler looks for these siblings of an imported image.
pub const IMAGE_SCALES: [f32; 5] = [1.0, 1.5, 2.0, 3.0, 4.0];

/// How many entries of a JS `scales` list are read: more than an asset
/// lists (one per scale of [`IMAGE_SCALES`]), and few enough that a sparse
/// array of a huge length costs nothing.
pub(crate) const SCALES_READ: usize = 8;

/// A set of [`IMAGE_SCALES`]: the variants an image asset has. Collected
/// from scales (`[1.0, 2.0].into_iter().collect()`), it keeps those of
/// [`IMAGE_SCALES`] and leaves any other value (NaN, negative, `2.5`)
/// out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct ImageScales(u8);

impl ImageScales {
    /// No variants: the URI is the only file.
    pub const NONE: ImageScales = ImageScales(0);

    /// This set with `scale` added, when it is one of [`IMAGE_SCALES`].
    #[must_use]
    pub(crate) fn with(self, scale: f32) -> ImageScales {
        match IMAGE_SCALES.iter().position(|s| *s == scale) {
            Some(i) => ImageScales(self.0 | 1 << i),
            None => self,
        }
    }

    /// Whether the set has no scale.
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The scales in the set, smallest first.
    pub fn iter(self) -> impl Iterator<Item = f32> {
        IMAGE_SCALES
            .into_iter()
            .enumerate()
            .filter(move |(i, _)| self.0 & 1 << i != 0)
            .map(|(_, s)| s)
    }

    /// The scale to load at `pixel_ratio`, as React Native picks: the
    /// smallest that is at least the ratio, otherwise the largest. `None`
    /// for an empty set.
    pub(crate) fn pick(self, pixel_ratio: f32) -> Option<f32> {
        self.iter()
            .find(|s| *s >= pixel_ratio)
            .or_else(|| self.iter().last())
    }
}

impl FromIterator<f32> for ImageScales {
    fn from_iter<I: IntoIterator<Item = f32>>(values: I) -> ImageScales {
        values.into_iter().fold(Self::NONE, ImageScales::with)
    }
}

/// Keyboard layout of an input (`keyboardType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum KeyboardType {
    /// Full keyboard.
    #[default]
    Default,
    /// Digits only (`number-pad`): no sign, no decimal separator.
    #[prop(rename = "number-pad")]
    Number,
    /// Digits and a decimal separator (`decimal-pad`).
    #[prop(rename = "decimal-pad")]
    Decimal,
    /// Numbers (`numeric`, React Native's): iOS's decimal pad, Android's
    /// number keyboard with a sign and a decimal separator.
    Numeric,
    /// Digits, a sign and punctuation (`numbers-and-punctuation`): iOS's
    /// numbers and punctuation keyboard, Android's signed decimal number
    /// keyboard (the closest it has).
    #[prop(rename = "numbers-and-punctuation")]
    NumbersAndPunctuation,
    /// E-mail addresses (`email-address`).
    #[prop(rename = "email-address")]
    Email,
    /// Phone numbers (`phone-pad`).
    #[prop(rename = "phone-pad")]
    Phone,
    /// URLs (`url`).
    Url,
}

/// The keyboard's look (`keyboardAppearance`, iOS).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum KeyboardAppearance {
    /// The system's: follows the app's appearance (default).
    #[default]
    Default,
    /// Light.
    Light,
    /// Dark.
    Dark,
}

/// Label of the return key (`returnKeyType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum ReturnKeyType {
    /// Return / new line.
    #[default]
    Default,
    /// Done.
    Done,
    /// Go.
    Go,
    /// Next.
    Next,
    /// Search.
    Search,
    /// Send.
    Send,
}

/// What an input does with what the user pastes (`pasteBehavior`); it
/// reports it either way (`onPaste`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum PasteBehavior {
    /// Inserts the pasted text (default). Images and files are never
    /// inserted: a text input holds text.
    #[default]
    Insert,
    /// Inserts nothing: the app does what it wants with `onPaste`'s text,
    /// images and files.
    Report,
}

/// A bar button UIKit draws itself, with the system's look, symbol or
/// label (`ios={{ headerLeftSystemItem }}`, `ios={{ headerRightSystemItem }}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum HeaderSystemItem {
    /// A plus (`UIBarButtonSystemItemAdd`).
    #[default]
    Add,
    /// The system's "Done" (`UIBarButtonSystemItemDone`).
    Done,
    /// A close mark (`UIBarButtonSystemItemClose`).
    Close,
    /// The system's "Edit" (`UIBarButtonSystemItemEdit`).
    Edit,
    /// A compose symbol (`UIBarButtonSystemItemCompose`).
    Compose,
    /// A magnifying glass (`UIBarButtonSystemItemSearch`).
    Search,
    /// The share symbol (`UIBarButtonSystemItemAction`).
    Share,
    /// A trash can (`UIBarButtonSystemItemTrash`).
    Trash,
    /// The system's "Save" (`UIBarButtonSystemItemSave`).
    Save,
    /// The system's "Cancel" (`UIBarButtonSystemItemCancel`).
    Cancel,
}

/// What an iOS bar button shows (`ios={{ headerLeftItems }}`, `ios={{
/// headerRightItems }}`): a system item, an SF Symbol, a text label, or an
/// SF Symbol with a title next to it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HeaderItemContent {
    /// A [`HeaderSystemItem`].
    SystemItem(HeaderSystemItem),
    /// An SF Symbol's name.
    Symbol(Arc<str>),
    /// A text title on the button.
    Label(Arc<str>),
    /// An SF Symbol (its name) and a title after it, in one button
    /// (`{ symbol, title }`).
    SymbolTitle {
        /// The SF Symbol's name.
        symbol: Arc<str>,
        /// The text after it.
        title: Arc<str>,
    },
}

/// An iOS navigation-bar button (`ios={{ headerLeftItems }}`, `ios={{
/// headerRightItems }}`), as
/// the platform sees it: numeric ids for presses and menu actions report
/// the root's [`EventKind::Menu`]. Rust apps build one with
/// [`crate::element::header::HeaderItem`] (handlers included); JS sets
/// `onPress` / `MenuItem.onSelect` and the runtime assigns the ids.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct HeaderItem {
    /// Optional UIKit transition identity, independent of the page-local key.
    pub transition_id: Option<Arc<str>>,
    /// Optional key for keeping a `UIBarButtonItem` across updates: a kept
    /// button takes the new title, symbol, label, menu and state in place.
    /// Without a key, a button is kept only while its position and its
    /// content are unchanged; any other change makes a new one. It is also
    /// the button's accessibility identifier, as a view's `testID` is:
    /// tests name it by `id:<key>`.
    pub key: Option<Arc<str>>,
    /// What the button shows.
    pub content: HeaderItemContent,
    /// VoiceOver's label when the content is a system item or symbol
    /// (the content's own text when it is a [`HeaderItemContent::Label`];
    /// the title when it is a [`HeaderItemContent::SymbolTitle`] and this
    /// is `None`).
    pub label: Option<Arc<str>>,
    /// Whether the button is disabled.
    pub disabled: bool,
    /// Reported as the root's [`EventKind::Menu`] when pressed with no
    /// menu (0: no handler).
    pub press_id: u32,
    /// A native pull-down menu of [`crate::desktop::MenuItem`]s; a press
    /// opens it instead of reporting [`Self::press_id`].
    pub menu: Option<Vec<crate::desktop::MenuItem>>,
    /// Keeps JS menu handlers alive through presentation and event delivery.
    #[doc(hidden)]
    pub menu_lifetime: Option<Arc<crate::element::header::MenuLifetime>>,
    /// Whether the button shares its background with the bar buttons next
    /// to it (default true). iOS 26 and later draw neighboring buttons in
    /// one glass capsule; false gives this one a capsule of its own
    /// (`UIBarButtonItem.sharesBackground`). Earlier iOS versions draw no
    /// such background and ignore it.
    pub shares_background: bool,
    /// Its badge, on the button's corner: a text (`"3"`, `"New"`), or `""`
    /// for a badge with no text, a dot. `None` shows none. iOS 26 and
    /// later draw the system's badge (`UIBarButtonItemBadge`). Earlier
    /// versions have no badge on bar buttons: a symbol button shows the
    /// symbol's badge variant instead (`bell` → `bell.badge`, its badge in
    /// red) where SF Symbols has one, a dot for a text too; other buttons
    /// show none.
    pub badge: Option<Arc<str>>,
}

impl HeaderItem {
    /// Builds a platform header button from its fields. `#[non_exhaustive]`
    /// keeps a struct literal off other crates; prefer
    /// [`crate::element::header::HeaderItem`] in Rust apps.
    #[doc(hidden)]
    pub fn from_parts(
        key: Option<Arc<str>>,
        content: HeaderItemContent,
        label: Option<Arc<str>>,
        disabled: bool,
        press_id: u32,
        menu: Option<Vec<crate::desktop::MenuItem>>,
    ) -> Self {
        Self {
            key,
            content,
            label,
            disabled,
            press_id,
            menu,
            transition_id: None,
            menu_lifetime: None,
            shares_background: true,
            badge: None,
        }
    }

    /// Sets [`Self::shares_background`] on a button made by
    /// [`Self::from_parts`].
    #[doc(hidden)]
    pub fn with_shares_background(mut self, shares: bool) -> Self {
        self.shares_background = shares;
        self
    }

    /// Sets [`Self::badge`] on a button made by [`Self::from_parts`].
    #[doc(hidden)]
    pub fn with_badge(mut self, badge: Option<Arc<str>>) -> Self {
        self.badge = badge;
        self
    }
}

/// What return does in an input (`submitBehavior`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum SubmitBehavior {
    /// Reports `onSubmit` and keeps the focus.
    Submit,
    /// Reports `onSubmit` and unfocuses the input.
    #[default]
    BlurAndSubmit,
    /// Inserts a line break (multiline inputs; a single line submits).
    Newline,
}

/// Automatic capitalization (`autoCapitalize`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum AutoCapitalize {
    /// Never.
    None,
    /// First letter of each sentence (default).
    #[default]
    Sentences,
    /// First letter of each word.
    Words,
    /// Every letter.
    Characters,
}

/// When a scroll view dismisses the keyboard (`keyboardDismissMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum KeyboardDismissMode {
    /// Never (default).
    #[default]
    None,
    /// As soon as a drag starts.
    #[prop(rename = "on-drag")]
    OnDrag,
    /// Follows the finger once a drag reaches the keyboard, and goes away or
    /// comes back when it lifts (iOS, Android 11 on; before, as `OnDrag`).
    Interactive,
}

/// The HTML element the web draws a view or text as (`web={{ element }}`),
/// for what `role` cannot say: paragraphs, landmarks, lists, emphasis, ...
/// Headings come from `role="header"` with `accessibilityLevel` and links
/// from a `Link` with an `href`, everywhere. Only the web reads it; the
/// layout, styles and events stay the view's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum WebElement {
    /// A paragraph (`<p>`).
    P,
    /// Navigation links (`<nav>`).
    Nav,
    /// The header of the page or a section (`<header>`), a landmark; a
    /// heading is `role="header"`.
    Header,
    /// The footer of the page or a section (`<footer>`).
    Footer,
    /// The page's main content (`<main>`).
    Main,
    /// A self-contained composition (`<article>`).
    Article,
    /// A section of a document (`<section>`).
    Section,
    /// Content aside from the main content (`<aside>`).
    Aside,
    /// An unordered list (`<ul>`).
    Ul,
    /// An ordered list (`<ol>`).
    Ol,
    /// An item of a list (`<li>`).
    Li,
    /// Strong importance (`<strong>`).
    Strong,
    /// Emphasis (`<em>`).
    Em,
    /// A quotation (`<blockquote>`).
    Blockquote,
    /// A figure (`<figure>`).
    Figure,
    /// A figure's caption (`<figcaption>`).
    Figcaption,
    /// A date or time (`<time>`).
    Time,
    /// Contact information (`<address>`).
    Address,
}

/// Which point of a page a snapping scroll view aligns to its start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum SnapAlignment {
    /// The snap point at the viewport's start.
    #[default]
    Start,
    /// At its center.
    Center,
    /// At its end.
    End,
}

/// Whether a tap in a scroll view dismisses the keyboard
/// (`keyboardShouldPersistTaps`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyboardTaps {
    /// A tap only dismisses the keyboard (default): nothing inside acts on
    /// it; long presses and drags go on as with the keyboard down.
    #[default]
    Never,
    /// Taps never dismiss the keyboard.
    Always,
    /// Taps that nothing handles dismiss the keyboard.
    Handled,
}

/// How far a scroll view's content fades out at each end of its axis
/// (`fadingEdgeLength`): `start` at the top (a horizontal view's left),
/// `end` at the bottom (right). Zero is no fade.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FadingEdge {
    /// The fade's length at the top (left) edge.
    pub start: Points,
    /// The fade's length at the bottom (right) edge.
    pub end: Points,
}

impl FadingEdge {
    /// The same length at both ends.
    pub fn both(length: Points) -> Self {
        Self {
            start: length,
            end: length,
        }
    }

    /// Whether neither end fades.
    pub fn is_none(&self) -> bool {
        self.start.0 <= 0.0 && self.end.0 <= 0.0
    }
}

/// Which scroll bar a scroll view or list shows (`scrollbar`).
#[derive(Debug, Clone, PartialEq, Default)]
pub enum ScrollbarSetting {
    /// Its scroll bar (`true`, the default): the platform's indicator, or
    /// the app's built-in bar once the app set a theme for every view
    /// (`nsh/base`'s `Scrollbar.setTheme`).
    #[default]
    Shown,
    /// None (`false`).
    Hidden,
    /// The app's built-in bar drawn as this theme says (an object): the
    /// `ScrollbarTheme` of `nsh/base`, which reads it.
    Themed(Arc<crate::JsonValue>),
    /// The app's built-in bar drawn as this theme says, as Rust gave it: a
    /// value of the theme type of the UI set that makes bars, with its
    /// maker (`nsh_base::ScrollbarTheme` converts into this).
    ThemeValue(crate::element::ScrollbarThemeValue),
}

impl From<bool> for ScrollbarSetting {
    fn from(shows: bool) -> Self {
        if shows { Self::Shown } else { Self::Hidden }
    }
}

crate::static_reactive!(ScrollbarSetting: ScrollbarSetting, bool);

impl crate::element::IntoReactive<Option<Vec<crate::element::desktop::MenuItem>>>
    for crate::element::Reactive<Vec<crate::element::desktop::MenuItem>>
{
    fn into_reactive(
        self,
    ) -> crate::element::Reactive<Option<Vec<crate::element::desktop::MenuItem>>> {
        self.map(Some)
    }
}

macro_rules! context_menu_from_reactive {
    ($ty:ident) => {
        impl crate::element::IntoReactive<Option<Vec<crate::element::desktop::MenuItem>>>
            for crate::element::$ty<Vec<crate::element::desktop::MenuItem>>
        {
            fn into_reactive(
                self,
            ) -> crate::element::Reactive<Option<Vec<crate::element::desktop::MenuItem>>> {
                crate::element::Reactive::Bound(std::rc::Rc::new(move || Some(self.get())))
            }
        }
    };
}

context_menu_from_reactive!(Signal);
context_menu_from_reactive!(ReadSignal);
context_menu_from_reactive!(Memo);

/// How an `<image>` is shown, besides its source.
#[derive(Debug, Clone, PartialEq, HostProps)]
pub enum ImageProp {
    /// `placeholder`: shown until `src` has loaded (best a local asset).
    #[prop(js = "placeholder", on = IMAGE, shared)]
    Placeholder(Option<ImageSource>),
    /// `blurRadius`: blurs the image by this radius in points (decoded once, off
    /// the main thread).
    #[prop(js = "blurRadius", on = IMAGE)]
    BlurRadius(Points),
    /// `fadeDuration`: how long a loaded image fades in, in milliseconds
    /// (default: the platform's, 0 on iOS and 300 on Android, like React
    /// Native).
    #[prop(js = "fadeDuration", min = 0, on = IMAGE)]
    FadeDuration(Option<f32>),
    /// Set by `svg()` where the platform draws the SVG itself (the web): its
    /// `currentColor` is the element's text color
    /// ([`crate::mount::ImageOptions::current_color`]).
    #[prop(js = "svgCurrentColor", internal)]
    SvgCurrentColor(bool),
}

/// A behavior property of a scroll view or list.
#[derive(Debug, Clone, PartialEq, HostProps)]
pub enum ScrollProp {
    /// `pagingEnabled`: stops at multiples of the viewport.
    #[prop(js = "pagingEnabled", on = SCROLLING)]
    Paging(bool),
    /// `snapToInterval`: stops at multiples of this length (0: off).
    #[prop(js = "snapToInterval", on = SCROLLING)]
    SnapInterval(Points),
    /// `snapToOffsets`: stops at these offsets.
    #[prop(js = "snapToOffsets", on = SCROLLING)]
    SnapOffsets(Vec<Points>),
    /// `snapToAlignment`: which point of an item aligns with the viewport with
    /// `snapToInterval`.
    #[prop(js = "snapToAlignment", on = SCROLLING)]
    SnapAlignment(SnapAlignment),
    /// `decelerationRate`: how fast a fling slows down: `"normal"`, `"fast"`, or
    /// the velocity kept per millisecond (0.998 / 0.99; 0 is the platform's
    /// default).
    #[prop(js = "decelerationRate", with = crate::js::host_values::deceleration, reset = ScrollProp::Deceleration(0.0), ts = "\"normal\" | \"fast\" | number", on = SCROLLING)]
    Deceleration(f32),
    /// `bounces`: overscroll past the edges (default true).
    #[prop(js = "bounces", default = true, on = SCROLLING)]
    Bounces(bool),
    /// `scrollsToTop`: a tap at the top of the window (the status bar's)
    /// scrolls it to its top (default true; iOS and Mac Catalyst, where
    /// UIKit does it: elsewhere ignored).
    #[prop(js = "scrollsToTop", default = true, on = SCROLLING)]
    ScrollsToTop(bool),
    /// `smoothWheel`: a mouse wheel's notches glide to where they point,
    /// eased in and out over 100–200 ms as Chromium's do, a run of notches
    /// one motion (default false: the platform's own, which lands at once
    /// on macOS and Linux and glides briefly on Windows). The desktops
    /// (macOS, Windows, Linux, GPUI); iOS and Android scroll with the
    /// system's views, the web with the browser's (both ignore it), as
    /// they do when the system reduces motion.
    #[prop(js = "smoothWheel", on = SCROLLING)]
    SmoothWheel(bool),
    /// `wheelMomentum`: a mouse wheel scrolls with momentum: a notch moves
    /// at once and eases to rest, a fast run goes farther by the notch and
    /// coasts on a little once it stops, and turning back stops it (default
    /// false). In place of `smoothWheel`'s glide, on the same platforms and
    /// likewise not while the system reduces motion.
    #[prop(js = "wheelMomentum", on = SCROLLING)]
    WheelMomentum(bool),
    /// `wheelLineHeight`: how far a mouse wheel's line scrolls, in points (0,
    /// the default: the platform's own, 10 on macOS, 16 on Windows, a
    /// notch's length after the view's on Linux). A line is the platform's:
    /// a notch on Linux, a third of one on Windows (the system's default),
    /// about one per notch on macOS, which accelerates quick runs. The
    /// desktops; ignored where `smoothWheel` is.
    #[prop(js = "wheelLineHeight", min = 0, on = SCROLLING)]
    WheelLineHeight(Points),
    /// `contentInset`: room around the content.
    #[prop(js = "contentInset", on = SCROLLING)]
    ContentInset(EdgeInsets),
    /// `scrollbarInset`: how far the scroll indicator keeps from each edge
    /// of the view, for bars that float over it (React Native's
    /// `scrollIndicatorInsets`); the content still scrolls under them.
    #[prop(js = "scrollbarInset", on = SCROLLING)]
    ScrollbarInset(EdgeInsets),
    /// `fadingEdgeLength`: the content fades out over this many points at
    /// an edge with more content beyond it, the scroll indicator left
    /// whole (Android's fading edges): a number for both ends of the
    /// axis, or `{ start, end }` (top / bottom; a horizontal view's left /
    /// right). The fade grows in as content passes the edge and is gone at
    /// the end it has reached. Default none.
    #[prop(js = "fadingEdgeLength", with = crate::js::host_values::fading_edge, reset = ScrollProp::FadingEdge(FadingEdge::default()), ts = "number | { start?: number; end?: number }", on = SCROLLING)]
    FadingEdge(FadingEdge),
    /// `contentOffset`: where it starts.
    #[prop(js = "contentOffset", with = crate::js::host_values::content_offset, once, ts = "Partial<Point>", on = SCROLLING)]
    ContentOffset(Point<Points>),
    /// `keyboardShouldPersistTaps`: whether a tap dismisses the keyboard: `"never"`
    /// (default: the tap only dismisses it), `"always"` (never dismisses),
    /// `"handled"` (unless something handles the tap).
    #[prop(js = "keyboardShouldPersistTaps", with = crate::js::host_values::keyboard_taps, reset = ScrollProp::KeyboardTaps(KeyboardTaps::Never), ts = "\"never\" | \"always\" | \"handled\" | boolean", on = SCROLLING)]
    KeyboardTaps(KeyboardTaps),
    /// `scrollEventThrottle`: minimum milliseconds between `onScroll` events
    /// within a phase. Subscribed drag, momentum and scroll-end events flush pending motion.
    #[prop(js = "scrollEventThrottle", on = SCROLLING)]
    EventThrottle(f32),
    /// `disableIntervalMomentum`: a fling moves one snap point at most.
    #[prop(js = "disableIntervalMomentum", on = SCROLLING)]
    DisableIntervalMomentum(bool),
    /// `minimumZoomScale`: the smallest zoom (default 1).
    #[prop(js = "minimumZoomScale", default = 1.0, on = SCROLL)]
    MinZoom(f32),
    /// `maximumZoomScale`: pinching zooms the content when it is above
    /// `minimumZoomScale` (default 1 both); zoomed in, it scrolls both ways.
    #[prop(js = "maximumZoomScale", default = 1.0, on = SCROLL)]
    MaxZoom(f32),
    /// `zoomScale`: zooms to this scale when it changes (the user's zoom is kept
    /// otherwise).
    #[prop(js = "zoomScale", default = 1.0, on = SCROLL)]
    Zoom(f32),
    /// `bouncesZoom`: pinching may go past the limits and springs back (default
    /// true).
    #[prop(js = "bouncesZoom", default = true, on = SCROLL)]
    BouncesZoom(bool),
    /// `zoomable`: the user can pinch to zoom (default true).
    #[prop(js = "zoomable", default = true, on = SCROLL, shared)]
    Pinch(bool),
    /// `centerContent`: content smaller than the viewport (zoomed out) is centered.
    #[prop(js = "centerContent", on = SCROLL)]
    CenterContent(bool),
    /// `refreshIndicator`: `{ height }`, the app draws its own
    /// pull-to-refresh indicator (from `pullValue`), `height` points tall:
    /// the platform's spinner is hidden, a pull refreshes once it reaches
    /// `height`, and refreshing keeps `height` above the content.
    #[prop(js = "refreshIndicator", with = crate::js::host_values::refresh_indicator, reset = ScrollProp::RefreshIndicator(None), ts = "{ height: number }", on = SCROLLING)]
    RefreshIndicator(Option<Points>),
}

/// What a list cell holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellSlot {
    /// A recycled item cell in this slot.
    Item(u32),
    /// `header`.
    Header,
    /// `footer`.
    Footer,
    /// `empty` (shown while there are no items).
    Empty,
}

/// A list's `contentStyle` (or `contentClass`): padding around the content, gaps
/// between rows and columns, and cell alignment on the cross axis.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ListContentStyle {
    /// Padding around the content.
    pub padding: EdgeInsets,
    /// Gap between rows (vertical lists) / columns (horizontal lists).
    pub row_gap: Points,
    /// Gap between columns (`numColumns`) of vertical lists.
    pub column_gap: Points,
    /// Cell alignment on the cross axis: stretch (default), flex-start, center
    /// or flex-end.
    pub align_items: Option<taffy::AlignItems>,
}

/// Where a list rests (`alignment`), as GPUI's `ListAlignment`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
#[non_exhaustive]
pub enum ListAlignment {
    /// At the start of its content (default).
    #[default]
    Top,
    /// At the end, like a chat log: the list opens there, stays there while
    /// the content grows and content shorter than the viewport lies at its
    /// bottom. Scrolled up, what is visible stays where it is; scrolled back
    /// to the end, the list stays there again.
    Bottom,
}

/// What a list scrolls in (`viewport`), fixed when the list is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
#[non_exhaustive]
pub enum ListViewport {
    /// A scroll view of its own (default).
    #[default]
    Own,
    /// The scroll view around it: the list lies in its parent's layout at
    /// its full length and renders the rows near that scroll view's
    /// viewport, so headers above it and other lists scroll with it as
    /// one page.
    Parent,
}

/// When list items count as viewable (React Native's `viewabilityConfig`).
/// Without thresholds, any visible pixel does.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Viewability {
    /// How much of the viewport an item must cover (TS:
    /// `viewAreaCoverageThreshold`, 0 to 1).
    pub view_area_coverage_threshold: Option<Percentage>,
    /// How much of an item must be visible (TS: `itemVisibleThreshold`, 0
    /// to 1).
    pub item_visible_threshold: Option<Percentage>,
    /// Covered viewport edges in points (TS: `viewportInset`). Only the
    /// scroll axis counts. Does not affect layout or scrolling.
    pub viewport_inset: EdgeInsets,
}

/// Where a header item goes (`<headeritem slot>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum HeaderSlot {
    /// Leading, after the back button.
    #[default]
    Left,
    /// Trailing.
    Right,
    /// Replaces the title.
    Title,
    /// Replaces the whole bar (`header`), where the platform draws it.
    Header,
}

/// What a shader transition without a `source` runs (`fallback`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum TransitionFallback {
    /// A cross-fade ([`crate::shader::crossfade`]).
    #[default]
    Fade,
    /// A cut: the children change at once (`"none"`).
    #[prop(rename = "none")]
    Cut,
}

/// How a screen enters and leaves (`animation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum ScreenAnimation {
    /// The system's push / pop transition on mobile, no animation on
    /// desktop ([`crate::element::is_desktop`]).
    #[default]
    Default,
    /// The page slides in from the side, on desktop too; iOS and Android
    /// run the system's push / pop transition. A dialog, which shares the
    /// prop, slides up (its default).
    Slide,
    /// Cross-fade.
    Fade,
    /// A shared-element (hero) transition: each view of the page with a
    /// `sharedElement` or `sharedBounds` key grows out of the view with
    /// that key showing on the page below, and goes back into it when the
    /// page is popped, while the rest of the page fades. A dialog fades.
    Shared,
    /// No animation.
    None,
}

/// Where a page's title sits in the native header (`headerTitleAlign`).
/// Android's toolbar honors it. iOS's system bar always centers the title
/// and ignores the value; the desktops and the web draw no native header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum HeaderTitleAlign {
    /// At the start, after the back button or the leading item (Android's
    /// default).
    #[default]
    Left,
    /// Centered across the header, between the leading and trailing items.
    Center,
}

/// How a shared element's content follows its bounds while they move
/// (`sharedResize`, `View::shared_resize`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
#[non_exhaustive]
pub enum SharedResize {
    /// The content is laid out at both ends, and each view in it moves
    /// from where it is at one end to where it is at the other with the
    /// element, on the same curve: an image keeps filling its frame as its
    /// fit says on every frame of the move. A text keeps the size it has at
    /// its end (its lines never break anew mid-move) and moves from where
    /// the other end's layout puts it, by the edge its alignment holds.
    /// Content that does not fit the bounds at an end (smaller than its
    /// minimum sizes) shows as the element's `overflow` says.
    #[default]
    Layout,
    /// The content keeps the layout it has at its end and is clipped to
    /// the moving bounds; once they settle it shows as its `overflow` says.
    Clip,
    /// The content is scaled from the size it is laid out at to the
    /// moving bounds, as Compose's `ScaleToBounds` does: evenly, filling
    /// their width, centered in them, and clipped to them. The element's
    /// own background, border and corners follow the bounds unscaled.
    Scale,
}

impl SharedResize {
    /// Where [`SharedResize::Scale`] draws content laid out at `content`
    /// in bounds of size `bounds`: the scale (the same on both axes, the
    /// bounds' width over the content's) and where the content's top left
    /// corner goes in the bounds, centering it. `None` when the content
    /// has no width (it is drawn as it is). As the scale is linear in the
    /// bounds' size, a platform may also animate it from where it starts to
    /// where it ends on the frame's curve.
    pub fn scale_to(content: Size<Points>, bounds: Size<Points>) -> Option<(f32, Point<Points>)> {
        let (w, h) = (content.width.0, content.height.0);
        if !(w > 0.0 && w.is_finite() && h.is_finite()) {
            return None;
        }
        let s = bounds.width.0 / w;
        if !s.is_finite() {
            return None;
        }
        let x = (bounds.width.0 - w * s) / 2.0;
        let y = (bounds.height.0 - h * s) / 2.0;
        Some((
            s,
            Point {
                x: Points(x),
                y: Points(y),
            },
        ))
    }
}

/// A screen option (`<NavPage title headerVisible ...>`).
#[derive(Debug, Clone, PartialEq, HostProps)]
pub enum ScreenProp {
    /// `title`: the header's title (iOS and Android: the system header;
    /// ignored on the desktops and the web, which show the app's `header`).
    #[prop(js = "title", on = SCREEN)]
    Title(Option<Arc<str>>),
    /// `headerVisible`: the system header shows (default true; iOS and
    /// Android).
    #[prop(js = "headerVisible", default = true, on = SCREEN)]
    HeaderVisible(bool),
    /// `hidesBottomBarWhenPushed`: the system tab bar leaves while this page
    /// is on top, moving with the transition (iOS and Android).
    #[prop(js = "hidesBottomBarWhenPushed", on = SCREEN)]
    HidesBottomBarWhenPushed(bool),
    /// `contentBackground` (the desktops: macOS, Windows, Linux and GPUI, and the web; ignored
    /// elsewhere): the opaque background in the window's color under the
    /// page's content, which hides the page below it. Off, the page has no
    /// background but its own, so what is under the stack (a window's glass
    /// or backdrop material) shows through it, and so does the page below
    /// while a transition runs.
    #[prop(js = "contentBackground", default = true, on = SCREEN)]
    ContentBackground(bool),
    /// `headerLargeTitle` (iOS: the system header; ignored elsewhere): a
    /// large title; the content scrolls under the header.
    #[prop(js = "headerLargeTitle", on = SCREEN)]
    HeaderLargeTitle(bool),
    /// `headerTransparent`: the content extends under the system header
    /// (iOS and Android).
    #[prop(js = "headerTransparent", on = SCREEN)]
    HeaderTransparent(bool),
    /// `headerShadowVisible` (iOS: the system header; Android's has none):
    /// the hairline under the header. Off, the bar has no shadow line, as
    /// iOS 26's own bars.
    #[prop(js = "headerShadowVisible", default = true, on = SCREEN)]
    HeaderShadowVisible(bool),
    /// `headerTitleAlign` (Android: the system header): where the title
    /// sits, `"left"` (the default) or `"center"`. iOS's system bar always
    /// centers the title and ignores the value; the desktops and the web
    /// draw no native header.
    #[prop(js = "headerTitleAlign", on = SCREEN)]
    HeaderTitleAlign(HeaderTitleAlign),
    /// `headerBackgroundOnScroll` (iOS and Android: the system header;
    /// ignored elsewhere): with `headerTransparent`, the header stays clear
    /// while the content rests at its top and shows its background once the
    /// content scrolls under it.
    #[prop(js = "headerBackgroundOnScroll", on = SCREEN)]
    HeaderBackgroundOnScroll(bool),
    /// `headerBackTitle` (iOS: the system header; ignored elsewhere): the
    /// label of the back button leading back to this page.
    #[prop(js = "headerBackTitle", on = SCREEN)]
    HeaderBackTitle(Option<Arc<str>>),
    /// `ios={{ headerRightSystemItem }}`: UIKit's own bar button in the
    /// system header's trailing slot, in place of the view of
    /// `headerRight`; a press on it is a press on the first pressable view
    /// of `headerRight`. Without a `headerRight`, nothing is drawn there.
    #[prop(ios = "headerRightSystemItem", on = SCREEN)]
    HeaderRightSystemItem(Option<HeaderSystemItem>),
    /// `ios={{ headerLeftSystemItem }}`: as `headerRightSystemItem`, in the
    /// leading slot, pressing the first pressable view of `headerLeft`.
    #[prop(ios = "headerLeftSystemItem", on = SCREEN)]
    HeaderLeftSystemItem(Option<HeaderSystemItem>),
    /// `ios={{ headerRightSymbol }}`: UIKit's own bar button showing the SF
    /// Symbol of that name (`"slider.horizontal.3"`) in the trailing slot,
    /// in place of the view of `headerRight`; a press on it is a press on
    /// the first pressable view of `headerRight`. `headerRightSystemItem`
    /// wins over it; an unknown name draws the view of `headerRight`.
    #[prop(ios = "headerRightSymbol", on = SCREEN)]
    HeaderRightSymbol(Option<Arc<str>>),
    /// `ios={{ headerLeftSymbol }}`: as `headerRightSymbol`, in the leading
    /// slot, pressing the first pressable view of `headerLeft`.
    #[prop(ios = "headerLeftSymbol", on = SCREEN)]
    HeaderLeftSymbol(Option<Arc<str>>),
    /// `ios={{ headerRightItems }}`: the trailing UIKit bar buttons, first
    /// at the trailing edge; a non-empty list wins over
    /// `headerRightSystemItem` / `headerRightSymbol` and leaves
    /// `headerRight`'s views out of the iOS bar (they stay the fallback on
    /// other platforms). An empty list is unset. A press without a menu,
    /// or a menu action, reports the root's `onMenu` with the item's id
    /// (its `onPress` / `onSelect`).
    #[prop(ios = "headerRightItems", on = SCREEN)]
    HeaderRightItems(Vec<HeaderItem>),
    /// `ios={{ headerLeftItems }}`: as `headerRightItems`, the leading
    /// UIKit bar buttons, first at the leading edge, after the back button
    /// when one shows; a non-empty list wins over `headerLeftSystemItem` /
    /// `headerLeftSymbol` and leaves `headerLeft`'s views out of the iOS
    /// bar.
    #[prop(ios = "headerLeftItems", on = SCREEN)]
    HeaderLeftItems(Vec<HeaderItem>),
    /// `headerBackVisible`: the system header's back button shows (default
    /// true; iOS and Android).
    #[prop(js = "headerBackVisible", default = true, on = SCREEN)]
    HeaderBackVisible(bool),
    /// `popOnSwipe`: the interactive back gesture pops (iOS swipe back,
    /// Android predictive back following the finger); the back buttons pop
    /// either way (default true).
    #[prop(js = "popOnSwipe", default = true, on = SCREEN)]
    PopOnSwipe(bool),
    /// `popOnBack`: the user leaves the page with the back buttons (header,
    /// Android back, the desktops' back keys and mouse button, the
    /// browser's back) and the swipe back (default true). False keeps it,
    /// e.g. to confirm discarding changes in `onBackPress` (called on every
    /// back press) and then `pop()`. Decided natively when the system asks,
    /// so set it before the user acts.
    #[prop(js = "popOnBack", default = true, on = SCREEN)]
    PopOnBack(bool),
    /// `animation`: how the page enters and leaves.
    #[prop(js = "animation", on = SCREEN)]
    Animation(ScreenAnimation),
    /// `ios={{ zoomTransition }}` (iOS 18+; elsewhere and on older iOS
    /// the page moves with its `animation`): the page zooms in from, and
    /// back into, the shared element of this key (`sharedElement` /
    /// `sharedBounds`) showing on the pages below it, as UIKit's
    /// `preferredTransition = .zoom` does, the swipe back and the pinch
    /// following the finger. No view showing with the key: the page moves
    /// as without it.
    /// Dialogs request the same transition. Sheets keep UIKit's detent
    /// gestures; full-screen dialogs support interactive downward dismissal.
    /// A matching shared element inside the dialog aligns the source
    /// with that view (for images, with its fitted picture).
    #[prop(ios = "zoomTransition", on = SCREEN | MODAL)]
    ZoomTransition(Option<Arc<str>>),
    /// `statusBar`: what the status bar shows while the page or dialog is
    /// up (iOS and Android; ignored on the desktops and the web), as a view
    /// controller's `preferredStatusBarStyle` decides it on iOS. The most
    /// recently shown page or dialog wins, field by field, over the pages
    /// below it and over the app's default (`nsh.json` `statusBar`). Pages
    /// and dialogs share it.
    #[prop(js = "statusBar", on = SCREEN | MODAL)]
    StatusBar(Option<StatusBarSetting>),
    /// `ios={{ supportedOrientations }}` / `android={{ supportedOrientations }}`:
    /// the orientations the screen may take while the page is shown
    /// (default: the app's). Of the pages in the tree and displayed (not
    /// under `display: none`, as a tab not shown is), the most recently
    /// shown one with a setting decides; the core sends the result as
    /// [`Command::Orientations`].
    ///
    /// [`crate::ModalConfig::PORTRAIT`] bits.
    #[prop(ios = "supportedOrientations", android = "supportedOrientations", with = crate::js::host_values::page_orientations, reset = ScreenProp::Orientations(0), ts = "(\"portrait\" | \"portrait-upside-down\" | \"landscape\" | \"landscape-left\" | \"landscape-right\")[]", on = SCREEN, shared)]
    Orientations(u8),
}

/// How a modal appears (`animation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum ModalAnimation {
    /// Slides up from the bottom (default).
    #[default]
    Slide,
    /// Fades in.
    Fade,
    /// Appears at once.
    None,
}

/// How a modal covers the screen (`presentation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum ModalPresentation {
    /// Covers the whole screen (default).
    #[default]
    FullScreen,
    /// A sheet that leaves the presenting content visible behind it.
    PageSheet,
    /// A smaller centered sheet on large screens.
    FormSheet,
}

/// A height a bottom sheet rests at (TS `SheetDetent`): `nsh-base`'s
/// `Sheet` and a dialog presented as an iOS sheet
/// ([`ModalPresentation::PageSheet`] / [`ModalPresentation::FormSheet`])
/// take a list of them as `detents`. Measured from the bottom of the
/// screen, never taller than the screen below the status bar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SheetDetent {
    /// About half the screen (TS `"medium"`).
    Medium,
    /// The screen below the status bar (TS `"large"`).
    Large,
    /// This many points tall (TS `{ height }`).
    Height(Points),
    /// This share, from 0 to 1, of the screen below the status bar (TS
    /// `{ fraction }`).
    Fraction(Percentage),
}

impl SheetDetent {
    /// As JSON: `"medium"`, `"large"`, `{ "height": n }` or
    /// `{ "fraction": n }`, as JS has it (the payload of
    /// [`EventKind::DetentChange`]).
    pub fn to_json(self) -> crate::JsonValue {
        let object = |key: &str, n: f32| {
            let mut map = serde_json::Map::new();
            map.insert(key.to_owned(), serde_json::json!(n));
            crate::JsonValue::Object(map)
        };
        match self {
            Self::Medium => crate::JsonValue::from("medium"),
            Self::Large => crate::JsonValue::from("large"),
            Self::Height(height) => object("height", height.0),
            Self::Fraction(fraction) => object("fraction", fraction.0),
        }
    }

    /// The detent JSON [`Self::to_json`] gives; `None` for anything else.
    pub fn from_json(value: &crate::JsonValue) -> Option<Self> {
        if let Some(name) = value.as_str() {
            return match name {
                "medium" => Some(Self::Medium),
                "large" => Some(Self::Large),
                _ => None,
            };
        }
        if let Some(height) = value.get("height").and_then(|v| v.as_f64()) {
            return Self::of_height(height);
        }
        Self::of_fraction(value.get("fraction").and_then(|v| v.as_f64())?)
    }

    /// `{ height }`, a height a sheet can rest at: finite, 0 or more.
    pub(crate) fn of_height(height: f64) -> Option<Self> {
        (height.is_finite() && height >= 0.0).then_some(Self::Height(Points(height as f32)))
    }

    /// `{ fraction }`, a share from 0 to 1 (`NaN` is none).
    pub(crate) fn of_fraction(fraction: f64) -> Option<Self> {
        (0.0..=1.0)
            .contains(&fraction)
            .then_some(Self::Fraction(Percentage(fraction as f32)))
    }

    /// The payload of [`EventKind::DetentChange`]: `{ detent }`.
    pub fn change_payload(self) -> EventPayload {
        let mut map = serde_json::Map::new();
        map.insert("detent".to_owned(), self.to_json());
        EventPayload::Json(crate::JsonValue::Object(map))
    }
}

impl crate::element::JsValue for SheetDetent {
    fn ts_type(types: &mut crate::element::TsTypes) -> String {
        types.declare("SheetDetent", |_| {
            "/** A height a bottom sheet rests at: `\"medium\"` (about half the screen), `\"large\"` (the screen below the status bar), `{ height }` in points or `{ fraction }` (0 to 1) of the large one. */\n\
             export type SheetDetent = \"medium\" | \"large\" | { height: number } | { fraction: number };\n"
                .to_owned()
        })
    }

    fn from_js(value: crate::element::JsIn<'_>) -> Result<Self, crate::element::PropError> {
        use crate::element::JsKind;
        let wanted = r#""medium", "large", `{ height }` (0 or more) or `{ fraction }` (0 to 1)"#;
        match value.kind() {
            JsKind::String => match value.as_string().as_deref() {
                Some("medium") => Ok(Self::Medium),
                Some("large") => Ok(Self::Large),
                _ => Err(value.expected(wanted)),
            },
            JsKind::Object => {
                let height = value.field("height")?;
                if let Some(height) = height.get().as_number() {
                    return Self::of_height(height).ok_or_else(|| value.expected(wanted));
                }
                let fraction = value.field("fraction")?;
                fraction
                    .get()
                    .as_number()
                    .and_then(Self::of_fraction)
                    .ok_or_else(|| value.expected(wanted))
            }
            _ => Err(value.expected(wanted)),
        }
    }

    fn to_js<'a>(
        &self,
        host: &'a dyn crate::element::JsHost,
    ) -> Result<crate::element::JsOwned<'a>, crate::element::PropError> {
        use crate::element::JsOwned;
        let object = |key: &str, n: f32| -> Result<JsOwned<'a>, crate::element::PropError> {
            let owned = JsOwned::new(host, host.new_object()?);
            host.set_field(owned.get().raw(), key, host.new_number(f64::from(n)))?;
            Ok(owned)
        };
        match *self {
            Self::Medium => "medium".to_owned().to_js(host),
            Self::Large => "large".to_owned().to_js(host),
            Self::Height(height) => object("height", height.0),
            Self::Fraction(fraction) => object("fraction", fraction.0),
        }
    }
}

/// A modal option (`<Dialog …>`).
#[derive(Debug, Clone, PartialEq, HostProps)]
pub enum ModalProp {
    /// `animation`: how the dialog appears. Pages and dialogs share the
    /// name, so JS's value arrives as [`ScreenProp::Animation`], which the
    /// core takes for this on a dialog.
    Animation(ModalAnimation),
    /// `presentation`: `"pageSheet"` / `"formSheet"` keep what is behind
    /// visible (iOS; ignored on Android, the desktops and the web, where a
    /// dialog is a transparent layer over the window and the app's popup
    /// and backdrop are all it shows).
    #[prop(js = "presentation", on = MODAL)]
    Presentation(ModalPresentation),
    /// `statusBarTranslucent` (Android): the content reaches under the status bar
    /// (default: it starts below).
    #[prop(android = "statusBarTranslucent", on = MODAL)]
    StatusBarTranslucent(bool),
    /// `supportedOrientations` (iOS): the orientations it allows (default: the
    /// presenter's).
    ///
    /// [`crate::ModalConfig::PORTRAIT`] bits.
    #[prop(ios = "supportedOrientations", with = crate::js::host_values::orientations, reset = ModalProp::Orientations(0), ts = "(\"portrait\" | \"portrait-upside-down\" | \"landscape\" | \"landscape-left\" | \"landscape-right\")[]", on = MODAL, shared)]
    Orientations(u8),
    /// `closeOnEscape`: Escape and the Android back button close it natively
    /// (default true); either way they call `onCancel`.
    #[prop(js = "closeOnEscape", default = true, on = MODAL)]
    CloseOnEscape(bool),
    /// `closeOnBackdropPress`: a press on the backdrop part
    /// (`backdropClass` / `backdropStyle`, rendered by the runtime) closes
    /// it (default true); either way it calls `onCancel`.
    #[prop(js = "closeOnBackdropPress", default = true, on = MODAL)]
    CloseOnBackdropPress(bool),
    /// `closeOnSwipe`: swiping a sheet down (iOS, phone browsers) closes it
    /// natively (default true); either way it calls `onCancel`.
    #[prop(js = "closeOnSwipe", default = true, on = MODAL)]
    CloseOnSwipe(bool),
    /// `autoFocus`: opening it gives the keyboard focus to its first
    /// control (default true; desktops and the web). With `false` no
    /// control in it has the focus until Tab moves it in; Tab still goes
    /// round inside it, and closing gives the focus back as before.
    #[prop(js = "autoFocus", default = true, on = MODAL, shared)]
    AutoFocus(bool),
    /// `detents`: the heights an iOS sheet (`presentation` `"pageSheet"` /
    /// `"formSheet"`) rests at (none by default: the system's full height).
    /// The user drags it between them, the system way; past the smallest
    /// it closes when `closeOnSwipe` allows. Ignored on other platforms and
    /// presentations: there, `Sheet` (`nsh/base`) rests at detents.
    #[prop(js = "detents", on = MODAL)]
    Detents(Vec<SheetDetent>),
    /// `detent`: the detent of `detents` the sheet rests at: it moves there
    /// when the value changes. The user's moves stand even when the app
    /// does not follow them; follow `onDetentChange` to keep the value in
    /// step.
    #[prop(js = "detent", on = MODAL)]
    Detent(Option<SheetDetent>),
    /// `defaultDetent`: the detent it opens at without `detent` (default
    /// the smallest).
    #[prop(js = "defaultDetent", on = MODAL)]
    DefaultDetent(Option<SheetDetent>),
    /// `grabber`: the sheet shows the system's grabber at its top (default
    /// false); screen readers move it between detents with it.
    #[prop(js = "grabber", on = MODAL)]
    Grabber(bool),
    /// `largestUndimmedDetent`: up to this detent of `detents`, what is
    /// behind the sheet is not dimmed and takes touches (default: dimmed at
    /// every detent).
    #[prop(js = "largestUndimmedDetent", on = MODAL)]
    LargestUndimmedDetent(Option<SheetDetent>),
    /// Internal (components): it is on its way out, kept mounted while its
    /// component's own exit motion runs (`nsh-base`'s `Sheet`), as
    /// [`OverlayProp::Closing`] is for an overlay. The web player keeps no
    /// history entry for it from then on.
    #[doc(hidden)]
    #[prop(reset = ModalProp::Closing(false))]
    Closing(bool),
}

/// An overlay option (`<Overlay …>`, [`crate::overlay`]).
#[derive(Debug, Clone, Copy, PartialEq, HostProps)]
pub enum OverlayProp {
    /// `anchor`: the view (a ref), the point (`{ x, y }` in the root view,
    /// as touches' `pageX` / `pageY`) or the box (`{ origin, size }` in the
    /// root view, as an input's caret `pageBounds`) it is placed against,
    /// following a view as it moves; without one it is laid out as a
    /// `position: fixed` box of its root view.
    #[prop(js = "anchor", with = crate::js::host_values::overlay_anchor, reset = OverlayProp::Anchor(OverlayAnchor::None), ts = "ViewRef | Point | Bounds | null", on = OVERLAY)]
    Anchor(OverlayAnchor),
    /// `placement`: the side of the anchor it goes on (default `"bottom"`);
    /// the other side when only that one has room.
    #[prop(js = "placement", on = OVERLAY)]
    Placement(Placement),
    /// `align`: how it lines up with the anchor along that side (default
    /// `"center"`; `"start"` / `"end"` follow the layout direction above and
    /// below).
    #[prop(js = "align", on = OVERLAY)]
    Align(Align),
    /// `offset`: the gap between the anchor and the overlay (default 0).
    #[prop(js = "offset", on = OVERLAY)]
    Offset(Points),
    /// `margin`: the distance it keeps from the edges of the root view's
    /// safe area (default 0).
    #[prop(js = "margin", on = OVERLAY)]
    Margin(Points),
    /// A hint (a tooltip) shown after the pointer rested on the anchor this
    /// long ([`crate::overlay::OverlayConfig::hint`]); set by components
    /// (`nsh-base`'s `Tooltip`).
    #[prop(reset = OverlayProp::Hint(None))]
    Hint(Option<std::time::Duration>),
    /// A hint shown or hidden whatever the pointer does
    /// ([`crate::overlay::OverlayConfig::open`]); set by components.
    #[prop(reset = OverlayProp::Open(None))]
    Open(Option<bool>),
    /// A view inside it laid over the anchor
    /// ([`crate::overlay::OverlayConfig::cover`]); set by components
    /// (`nsh-base`'s `Select`: the selected item over the trigger).
    #[prop(reset = OverlayProp::Cover(None))]
    Cover(Option<NodeId>),
    /// Internal (components): replaces the placement anchor as the view
    /// excluded from `onPressOutside` (`Some(Some(id))` excludes `id`,
    /// `Some(None)` excludes no external view, `None` falls back to the
    /// anchor).
    #[doc(hidden)]
    #[prop(reset = OverlayProp::Trigger(None))]
    Trigger(Option<Option<NodeId>>),
    /// Internal (components): a press outside leaves it open (`nsh-base`'s
    /// `Popover` and `Menu` with `closeOnPressOutside={false}`), so a
    /// secondary click outside it goes on to what is under the pointer as
    /// it hears `onPressOutside`: the view there hears `onContextMenu` (or
    /// the platform's menu opens) rather than the click only telling it.
    #[doc(hidden)]
    #[prop(reset = OverlayProp::PassSecondaryPress(false))]
    PassSecondaryPress(bool),
    /// `closing`: it is on its way out (kept mounted while its exit
    /// animation runs, as `nsh-base`'s popups do), so it takes no Escape,
    /// back or presses outside: they go to what is under it, as if it were
    /// gone (default `false`).
    #[prop(js = "closing", reset = OverlayProp::Closing(false), on = OVERLAY)]
    Closing(bool),
    /// Internal (components): it hears Escape but not the back button or
    /// VoiceOver's escape gesture (`nsh-base`'s toast stack, which the app
    /// shows by itself): they go to what is under it, as if it were not
    /// shown.
    #[doc(hidden)]
    #[prop(reset = OverlayProp::EscapeOnly(false))]
    EscapeOnly(bool),
    /// It holds the drag preview of the view it is in (Rust's
    /// `drag_preview`): hidden until that view is dragged, then shown at
    /// the pointer (internal, `core/drag.rs`).
    #[doc(hidden)]
    #[prop(reset = OverlayProp::DragPreview(false))]
    DragPreview(bool),
}

/// Input for a web view's page, delivered as the user's hands give it: the
/// page's events are trusted (`isTrusted`), which scripts it injects cannot
/// make (`WebView`'s `sendInput`). Needs `capabilities.webview.input`.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum WebInput {
    /// A primary click at a point of the page's viewport: CSS pixels, which
    /// are points at the page's own zoom (what `getBoundingClientRect()`
    /// reports).
    Click {
        /// From the viewport's left edge.
        x: Points,
        /// From the viewport's top edge.
        y: Points,
    },
    /// Text typed into what has the page's keyboard focus.
    Text(String),
    /// A key pressed and released.
    Key(WebKey),
}

/// A page a web view loads with headers on its request (`WebView`'s
/// `load`): the document request carries them; the page's subresources,
/// its later navigations and reloads do not. Debug output names the
/// headers but never shows their values (they are credentials, as
/// `Authorization`).
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct WebLoad {
    /// The URL to load.
    pub src: String,
    /// The request's headers, in order: names are HTTP tokens and values
    /// have no line breaks or NULs ([`WebLoad::new`] checks).
    pub headers: Vec<(String, String)>,
}

impl WebLoad {
    /// A load of `src` with `headers`; `None` when a header's name is not
    /// an HTTP token (RFC 9110's `tchar`s) or its value holds a CR, LF or
    /// NUL, which would let it end the header and start another.
    pub fn new(src: impl Into<String>, headers: Vec<(String, String)>) -> Option<Self> {
        let token = |name: &str| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
        };
        let value = |value: &str| !value.contains(['\r', '\n', '\0']);
        headers
            .iter()
            .all(|(n, v)| token(n) && value(v))
            .then(|| Self {
                src: src.into(),
                headers,
            })
    }
}

impl std::fmt::Debug for WebLoad {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(n, _)| n.as_str()).collect();
        f.debug_struct("WebLoad")
            .field("src", &self.src)
            .field("headers", &names)
            .finish()
    }
}

/// A key `WebInput::Key` presses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WebKey {
    /// Return: submits a form, confirms a field.
    Enter,
    /// Moves the focus forward.
    Tab,
    /// Escape.
    Escape,
    /// Deletes backward.
    Backspace,
}

impl WebKey {
    /// The key a DOM `KeyboardEvent.key` names (`"Enter"`, ...).
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "Enter" => Self::Enter,
            "Tab" => Self::Tab,
            "Escape" => Self::Escape,
            "Backspace" => Self::Backspace,
            _ => return None,
        })
    }
}

/// Where `reveal` puts a view along the axis of a scroll view around it
/// (GPUI's `ScrollStrategy`, with the DOM's `ScrollLogicalPosition`
/// names, as [`SnapAlignment`]). Physical: start and end are top and
/// bottom along a vertical scroll view, left and right along a horizontal
/// one, in either writing direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
#[non_exhaustive]
pub enum ScrollAlignment {
    /// Its start at the start of the viewport.
    #[default]
    Start,
    /// Its middle in the middle of the viewport.
    Center,
    /// Its end at the end of the viewport.
    End,
    /// Nowhere new while it is in full view or covers the viewport; else
    /// the edge it is past at that edge of the viewport, or, when it is
    /// longer than the viewport, its other edge at the viewport's other
    /// edge (CSSOM View's).
    Nearest,
}

/// How `reveal` scrolls ([`crate::element::ElementRef::reveal`], TS
/// `ref.reveal(options)`). It places the view from the layout and the
/// zoom scales the platforms last reported, as `measure()` does:
/// transforms (animations included) and a `zoomTo` not applied yet are not
/// taken into account.
///
/// ```
/// # use nsh_core::{RevealOptions, ScrollAlignment};
/// let options = RevealOptions::default().vertical(ScrollAlignment::Center);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct RevealOptions {
    /// Along vertical scroll views; `Start` by default.
    pub vertical: ScrollAlignment,
    /// Along horizontal scroll views; `Nearest` by default.
    pub horizontal: ScrollAlignment,
    /// Animate the scrolls; `true` by default, as `scroll_to`'s.
    pub animated: bool,
}

impl Default for RevealOptions {
    fn default() -> Self {
        Self {
            vertical: ScrollAlignment::Start,
            horizontal: ScrollAlignment::Nearest,
            animated: true,
        }
    }
}

impl RevealOptions {
    /// Sets where the view goes along vertical scroll views.
    pub fn vertical(mut self, alignment: ScrollAlignment) -> Self {
        self.vertical = alignment;
        self
    }

    /// Sets where the view goes along horizontal scroll views.
    pub fn horizontal(mut self, alignment: ScrollAlignment) -> Self {
        self.horizontal = alignment;
        self
    }

    /// Sets whether the scrolls animate.
    pub fn animated(mut self, animated: bool) -> Self {
        self.animated = animated;
        self
    }
}

/// An imperative call on a native view (`ref.focus()` and the like).
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Focus an input (show the keyboard).
    Focus,
    /// [`Command::Focus`], leaving the scroll views around the view where
    /// they are: the pointer gave it the focus, so it is where the pointer
    /// is (`ElementRef::focus_in_place`). Where a focus never scrolls, the
    /// same as [`Command::Focus`].
    FocusInPlace,
    /// Unfocus an input; on the root view, unfocus whatever is focused.
    Blur,
    /// Clear the selection of a selectable view (`ViewProps::selectable_view`)
    /// the view is, is inside or holds.
    ClearSelection,
    /// Select all the text of the selectable view (`ViewProps::selectable_view`)
    /// the view is or is inside, as the selection menu's Select All does.
    SelectAll,
    /// Scroll a scroll view to an offset.
    ScrollTo {
        /// Horizontal offset.
        x: Points,
        /// Vertical offset.
        y: Points,
        /// Animate the change.
        animated: bool,
    },
    /// Move a scroll view's content by a delta, as the core's own anchoring
    /// does (resolved by the core into `MountItem::ScrollBy`; never mounted
    /// as a command): a drag, a glide or an animation going on moves along
    /// instead of ending, as a `ScrollTo` ends it. A list ignores it: it
    /// keeps its rows in place itself.
    ScrollBy {
        /// Horizontal distance (used by a horizontal scroll view).
        x: Points,
        /// Vertical distance (used by a vertical scroll view).
        y: Points,
    },
    /// Animate the layout changes of the next commit. On the root, all of
    /// them; on a node, with its `update`, only the frames that node's
    /// change moves (`ElementRef::animate_layout`, `core/layout_scope.rs`).
    LayoutAnimation(LayoutAnimation),
    /// Leave the app (Android back handling; on the root).
    ExitApp,
    /// The app's address (`UrlScheme.setUrl`, `set_app_url`; on the root):
    /// the web replaces the current history entry's; iOS and macOS give it
    /// to the system when the app opts in (Handoff); the other
    /// platforms keep none ([`crate::url_scheme`]).
    SetAppUrl(String),
    /// The app's address as an entry of its own after the current one
    /// (`UrlScheme.setUrl(url, { history: "push" })`, `set_app_url_with`; on
    /// the root): the web pushes one unless the same turn pushed a page's
    /// or it is the address shown; iOS and macOS take it as
    /// [`Command::SetAppUrl`]; the other platforms keep none.
    PushAppUrl(String),
    /// What the back button does when none of the app's listeners took
    /// it: the innermost stack pops (or asks, with `popOnBack` false); with
    /// none, the app leaves on Android (on the root). On the root of a
    /// window of the app's own, a desktop goes back in that window: an
    /// Escape in its newest dialog that a view passed on and nothing took.
    Back,
    /// Reload a web view.
    Reload,
    /// Go back in a web view's history.
    GoBack,
    /// Go forward in a web view's history.
    GoForward,
    /// Stop loading a web view.
    StopLoading,
    /// Run JavaScript in a web view's page.
    InjectJavaScript(String),
    /// Run a script in a web view's page for its result
    /// ([`crate::platform::web_evaluation`]); the platform answers on this
    /// node with [`EventKind::WebEvaluation`] (`id`: the request, `data`:
    /// the JSON envelope), once.
    Evaluate {
        /// The engine's request, echoed in the reply.
        request: u32,
        /// The app's script.
        script: String,
    },
    /// Give up request `request` of [`Command::Evaluate`]: release what the
    /// platform keeps for it, answering nothing.
    CancelEvaluate {
        /// The request.
        request: u32,
    },
    /// Send a message to a web view's page (`window.onmessage` data).
    PostMessage(String),
    /// Send a JSON-compatible control message to a `<PluginSurface>` via `SpaceBridge.onMessage`.
    PluginMessage(crate::JsonValue),
    /// Send raw bytes to a `<PluginSurface>` via `SpaceBridge.onBinary` without JSON encoding.
    PluginBinary(Vec<u8>),
    /// Request or release pointer lock on this view. Pressing Escape always releases pointer lock immediately.
    SetPointerLock(bool),
    /// Give a web view's page input as the user's own (trusted events).
    SendInput(WebInput),
    /// Load a page in a web view with headers on its request.
    Load(WebLoad),
    /// Seek a video to a time in seconds.
    Seek(f64),
    /// Capture a PNG frame of a video (decodes at `time` seconds on macOS/iOS/Web,
    /// or captures the currently decoded frame on Windows/Linux/Android); replies
    /// with [`EventKind::FrameCapture`].
    CaptureFrame {
        /// Caller-chosen tag echoed back on [`EventKind::FrameCapture`].
        request: String,
        /// Time in seconds, or `None` for the current playback position.
        time: Option<f64>,
    },
    /// Scroll a list to an item (resolved by the core into `ScrollTo`).
    ScrollToIndex {
        /// The item.
        index: u32,
        /// Animate the change.
        animated: bool,
        /// Wait while the list is hovered or contains keyboard focus; keep only
        /// the latest automatic target and resume when it becomes idle.
        automatic: bool,
        /// Where the item ends up: 0 at the start of the viewport, 1 at the
        /// end, 0.5 in the middle.
        view_position: Percentage,
        /// Extra distance from that position.
        view_offset: Points,
    },
    /// Zoom a zoomable scroll view to `scale`, with the content point
    /// (`x`, `y`) (points, unzoomed) in the middle of the viewport, or
    /// around the viewport's middle.
    ZoomTo {
        /// The zoom scale (clamped to the view's limits).
        scale: f32,
        /// The content point to center.
        center: Option<Point<Points>>,
        /// Animate the change.
        animated: bool,
    },
    /// Scroll the scroll views around the view so it shows (resolved by
    /// the core into their `ScrollTo`; never mounted).
    Reveal(RevealOptions),
    /// Scroll a list to the end of its content.
    ScrollToEnd {
        /// Animate the change.
        animated: bool,
    },
    /// Set the status bar (on the root): what the platform shows.
    StatusBar(StatusBarConfig),
    /// The design tokens the app is drawn with (on the root), sent when
    /// they change ([`crate::Core::tokens`]): what the platform's own
    /// controls (Linux's menus, Android's and iOS's alerts and action
    /// sheets) take their colors from, by the tokens' names (`popover`,
    /// `accent`, `border`, ...).
    Tokens(std::sync::Arc<crate::element::Tokens>),
    /// The language the app's text shows in ([`crate::i18n`]: its selected
    /// language, `setLocale`'s or the embedding app's included), on the
    /// root of an iOS or Android surface, sent when it changes: the words
    /// the platform speaks for states it has no system words for
    /// (checked, expanded, invalid...) follow it.
    TextLocale(crate::platform::Locale),
    /// Change what functions set for the status bar (on the root): the
    /// core merges it under the settings components render and sends
    /// [`Command::StatusBar`] when the result changes.
    SetStatusBar(StatusBarSetting),
    /// Show an alert or action sheet (on the root); the answer comes back
    /// as [`EventKind::Dialog`].
    Dialog(Box<AlertDialogRequest>),
    /// Close the dialog [`Command::Dialog`] showed with this id (on the
    /// root), as if dismissed, without reporting an answer: the app no
    /// longer wants one, and the core has already answered it.
    CloseDialog(u32),
    /// A JS responder took the touches on this view: `block` keeps native
    /// scroll views around it from taking them over.
    SetJsResponder {
        /// Block native scrolling.
        block: bool,
    },
    /// The JS responder let go (on the root).
    ClearJsResponder,
    /// The press going on in this view (or a view inside it) ends without
    /// its release: no `onPressUp` or `onPress` follow, and its `active:`
    /// styles reset at once (a context menu opened by a held finger). The
    /// core handles it; platforms never see it.
    #[doc(hidden)]
    CancelPress,
    /// Select a range of an input (UTF-16 units; equal for a caret).
    /// Platforms drop it when the same batch brought the input a value
    /// they dropped as stale (`MountItem::InputValue`'s `count`): its
    /// offsets are for the text JS had, not for what the user typed since.
    SetSelection {
        /// Start.
        start: u32,
        /// End.
        end: u32,
    },
    /// Put an input's caret where a press at this point (the input's
    /// coordinates) would: a press a component passes on to the input
    /// (`ElementRef::press_at`), sent after [`Command::FocusInPlace`].
    /// Nothing while the input is not edited, nor over the text its focus
    /// just selected (`selectTextOnFocus`), as a click's. The GPUI
    /// backend leaves the caret where the focus put it.
    SetSelectionAt(Point<Points>),
    /// Insert text into an input in place of its selection, as the user's
    /// edit: the input's `maxLength` and line rules apply, `onChangeText`
    /// reports it, no key is reported, and where the platform keeps an
    /// undo history it is a step of it (unlike a new `value`). With
    /// `pasteBehavior` `"report"`, the app inserts a paste it allowed or
    /// rewrote this way.
    InsertText(String),
    /// End the input method's composition in an input, as the user's
    /// commit would: what it composed stays in the text (`onChangeText`
    /// reports it where the platform kept it out of the text), then a
    /// value JS wrote during the composition applies, as at any
    /// composition's end. Platforms that keep the composition out of the
    /// text (Linux, Windows) let such a value replace what was composed
    /// rather than commit it first: committing would be a newer edit that
    /// drops the value as stale. Nothing happens without a composition.
    CommitComposition,
    /// Have the screen reader read a message (on the root).
    Announce(String),
    /// Turn the performance monitor on or off (on the root;
    /// `setFpsEnabled`): what the platform has of one, the
    /// macOS panel or the other platforms' `nsh::fps` lines. Platforms
    /// without a monitor ignore it.
    PerfMonitor(bool),
    /// How the performance monitor shows (on the root; `setFpsMode`): its
    /// whole panel, collapsed to its frame rate, or nothing while it still
    /// measures. Platforms without a panel ignore it.
    PerfMonitorMode(FpsMode),
    /// Load the image at `uri` (keeping its bytes for views that show it
    /// next) and report its pixel size as [`EventKind::ImageInfo`] `id`
    /// (on the root).
    ImageInfo {
        /// The request.
        id: u32,
        /// URL or `asset:/` URI.
        uri: String,
    },
    /// Move the screen reader's focus to this view.
    AccessibilityFocus,
    /// Measure the view with this commit's layout (`ref.measure()`):
    /// answered by the core in its events for promise `call`
    /// ([`crate::element::JsEvent::Reply`]: a [`crate::Measurement`], or null
    /// when the view is not laid out); never mounted.
    Measure {
        /// The call to answer.
        call: u32,
    },
    /// Where a list's viewport starts among its rows, with this commit's
    /// layout (`ref.measureScrollPosition()`): answered by the core in its
    /// events for promise `call` (a [`crate::ListScrollPosition`], or null
    /// for a view that is no list or a list without items); never
    /// mounted.
    MeasureScrollPosition {
        /// The call to answer.
        call: u32,
    },
    /// Put `text` on the system clipboard (on the root; `Clipboard.writeText`).
    SetClipboard(String),
    /// Put one item on the system clipboard, each of its formats in one
    /// write: the text as plain text, the HTML (when it has some) as the
    /// platform's HTML type, which apps that read formatting paste (on the
    /// root; `Clipboard.write`). A platform without an HTML type puts the
    /// text only. New formats of [`crate::element::ClipboardItem`] come in
    /// the same command.
    SetClipboardItem(crate::element::ClipboardItem),
    /// Read the system clipboard and report it as [`EventKind::Clipboard`]
    /// `id` (on the root): `has` and, unless `has_only`, `text`. Asking
    /// only whether it holds text does not read it (no iOS paste notice).
    ReadClipboard {
        /// The request.
        id: u32,
        /// Only whether it holds text (`Clipboard.hasText`).
        has_only: bool,
    },
    /// Put the image of a `data:` URI on the system clipboard, replacing
    /// what it holds (on the root; `Clipboard.writeImage`).
    SetClipboardImage(String),
    /// Read the image on the system clipboard and report it as
    /// [`EventKind::Clipboard`] `id` (on the root): `has` and, unless
    /// `has_only`, the image as a `data:` URI (`uri`) and its size in
    /// pixels (`width`, `height`), or for an image over
    /// [`crate::platform::clipboard::MAX_IMAGE_BYTES`] its size in bytes
    /// (`tooLarge`; [`crate::platform::clipboard::image_answer`]).
    ReadClipboardImage {
        /// The request.
        id: u32,
        /// Only whether it holds an image (`Clipboard.hasImage`).
        has_only: bool,
    },
    /// Read the local files on the system clipboard (files copied in a
    /// file manager) and report them as [`EventKind::Clipboard`] `id` (on
    /// the root): `has` and `files`, their `file:` URLs one per line.
    ReadClipboardFiles {
        /// The request.
        id: u32,
    },
    /// Show the system's picker for images (on the root;
    /// `Picker.pickImages`), prepare the picked ones as `request` says
    /// ([`crate::picker`]) and report them as [`EventKind::Pick`]
    /// ([`EventPayload::Picked`] `id`; no files when cancelled).
    PickImages {
        /// The request.
        id: u32,
        /// What to show and how to prepare the images.
        request: crate::picker::PickRequest,
    },
    /// Show the system's picker for files of any type (on the root;
    /// `Picker.pickFiles`) and report the picked ones, their bytes as they
    /// are, as [`EventKind::Pick`] ([`EventPayload::Picked`] `id`; no files
    /// when cancelled; [`crate::picker`]).
    PickFiles {
        /// The request.
        id: u32,
        /// What to show.
        request: crate::picker::FilePickRequest,
    },
    /// Open `url` outside the app (on the root; `openUrl` of `nsh/device`,
    /// [`crate::open_url`]): the browser, the mail or phone app, the app
    /// that registered its scheme. Report whether it opened as
    /// [`EventKind::OpenUrl`] `id`. The core sends it once the URL was
    /// checked and the embedding app did not take it.
    OpenUrl {
        /// The request.
        id: u32,
        /// The URL ([`crate::open_url::check_url`] passed it).
        url: String,
    },
    /// Open the app's own page in the system's settings (on the root;
    /// `nsh/mobile`'s `AppSettings.open`,
    /// [`crate::mobile::open_app_settings`]): iOS's
    /// `UIApplication.openSettingsURLString`, Android's application
    /// details. Report whether the system opened it as
    /// [`EventKind::OpenAppSettings`] `id`. Sent only on platforms whose
    /// [`crate::platform::Environment::app_settings`] is set.
    OpenAppSettings {
        /// The request.
        id: u32,
    },
    /// Let the user pick a color anywhere on the screen (on the root; a
    /// color picker's eyedropper, [`crate::element::ambient::pick_screen_color`]):
    /// the system's color sampler or the browser's `EyeDropper`. Report it
    /// as [`EventKind::ScreenColor`] `id`, with no `color` when the user
    /// cancelled. Sent only on platforms whose
    /// [`crate::platform::Environment::screen_color`] is set.
    PickScreenColor {
        /// The request.
        id: u32,
    },
    /// Render `drawing` offscreen into a `width` × `height` pixel image
    /// (on the root; `OffscreenCanvas`'s `convertToBlob`,
    /// [`crate::canvas::render`]): replay it as a canvas of `scale` pixels
    /// per point draws it on screen, into a bitmap of its own that starts
    /// transparent, its animated values at 0, and report the encoded image
    /// as [`EventKind::CanvasImage`] `id` ([`EventPayload::CanvasImage`]).
    /// Sent only on platforms whose
    /// [`crate::platform::Environment::canvas_render`] is set, with a size
    /// [`crate::canvas::render::pixel_size`] passed.
    RenderCanvas {
        /// The request.
        id: u32,
        /// What to draw, in points.
        drawing: std::sync::Arc<crate::canvas::Drawing>,
        /// The image's width in pixels.
        width: u32,
        /// The image's height in pixels.
        height: u32,
        /// Pixels per point.
        scale: f32,
        /// The encoding.
        format: crate::canvas::render::ImageFormat,
    },
    /// Carry out `request` on local paths (on the root;
    /// [`crate::file_dialog`]): show the open or save dialog, open a file
    /// in its app, show it in the file manager or move it to the trash.
    /// Report it as [`EventKind::FileRequest`] `id`
    /// ([`EventPayload::FileRequest`]). Sent only on platforms whose
    /// [`crate::platform::Environment::file_requests`] is set.
    FileRequest {
        /// The request.
        id: u32,
        /// What to do.
        request: Box<crate::file_dialog::FileRequest>,
    },
    /// Load, play and free sounds, open and drive players (on the root;
    /// `Sound` and `AudioPlayer` of `nsh`, [`crate::audio`]) and report
    /// what happens as [`EventKind::Audio`] ([`EventPayload::Audio`]). Sent
    /// only on platforms whose [`crate::platform::Environment::audio`] is
    /// set.
    Audio(crate::audio::AudioCommand),
    /// Show a notification, ask for the permission, set the app's badge
    /// (on the root; `Notifications` of `nsh`, [`crate::notifications`]).
    Notification(crate::notifications::NotificationCommand),
    /// Drive the system's media controls: Now Playing metadata, playback
    /// state and enabled transport actions (on the root; `MediaSession` of
    /// `nsh`, [`crate::media_session`]).
    MediaSession(crate::media_session::MediaSessionCommand),
    /// Play a haptic (on the root; `Haptics` of `nsh/mobile`,
    /// [`crate::element::haptic`]). Platforms without haptics ignore it.
    Haptic(Haptic),
    /// The orientations the screen may take (on the root; the
    /// `supportedOrientations` of the page shown, [`ScreenProp::Orientations`]):
    /// [`crate::ModalConfig::PORTRAIT`] bits, 0 for the app's own. iOS and
    /// Android; the other platforms ignore it.
    Orientations(u8),
    /// A desktop command (on the root; `nsh/desktop`): the window, its
    /// title bar, menus. Mobile platforms ignore it.
    Desktop(Box<crate::desktop::DesktopCommand>),
    /// Call function `name` of the app embedding NSH (on the root;
    /// `nsh/host`'s `host.call`): the platform answers with
    /// [`EventKind::Host`] `{ type: "reply", id, .. }`. Sent only on
    /// platforms whose [`crate::platform::Environment::host`] is set, for
    /// functions the app's `capabilities.host` grants.
    HostCall {
        /// The call, echoed by the reply.
        id: u64,
        /// The host's function.
        name: String,
        /// Its argument (any JSON value; `null` without one).
        args: crate::JsonValue,
    },
    /// Hand `args` to function `name` of the app embedding NSH, with no
    /// answer (on the root; `nsh/host`'s `host.post` without a native SDK
    /// channel). Sent only on platforms whose
    /// [`crate::platform::Environment::host`] is set, for functions the
    /// app's `capabilities.host` grants.
    HostPost {
        /// The host's function.
        name: String,
        /// Its argument (any JSON value; `null` without one).
        args: crate::JsonValue,
    },
    /// A call on a registered native component (`ref.command(name, args)`).
    Native {
        /// The command.
        name: Arc<str>,
        /// Its arguments (any JSON value).
        args: crate::JsonValue,
    },
    /// Open the system's edit menu over `bounds` (in the root view) on an
    /// input that has the focus: the menu of a component that draws its
    /// own text selection (`RichEditor`'s on touch screens, and on a right
    /// click on the desktops). UIKit's `UIEditMenuInteraction` on iOS, a
    /// floating `ActionMode` on Android, a popover menu at `bounds` on
    /// Linux, an `NSMenu` at `bounds`' origin on macOS; platforms without
    /// such a menu ignore it. It offers `actions`, in the
    /// platform's order: Paste pastes into the input as the user's paste
    /// does (`onPaste`), the others are reported as
    /// [`EventKind::EditAction`]. The menu closes when an action is chosen.
    OpenEditMenu {
        /// What the menu points at, in the root view.
        bounds: Bounds<Points>,
        /// The actions it offers; those that cannot apply are left out,
        /// not disabled.
        actions: Vec<EditAction>,
    },
    /// Close the edit menu [`Command::OpenEditMenu`] opened on an input.
    CloseEditMenu,
    /// A request on a web view ([`crate::webview`]) sent once the target is
    /// known to be a mounted, granted web view; the platform answers on
    /// this node with [`EventKind::WebViewReply`] (`id`: the request).
    WebViewRequest(crate::webview::WebViewRequest),
}

/// An editing action of an edit menu ([`Command::OpenEditMenu`],
/// [`EventKind::EditAction`]): gpui-base's input actions of the same names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PropEnum)]
#[non_exhaustive]
pub enum EditAction {
    /// Cut the selection.
    Cut,
    /// Copy the selection.
    Copy,
    /// Paste the clipboard (the input's own paste).
    Paste,
    /// Select everything.
    SelectAll,
}

/// A haptic the device plays ([`Command::Haptic`], TS: `Haptics` of
/// `nsh/mobile`): grouped as UIKit's feedback generators and Expo's API —
/// a selection that changed, an impact by weight, a task's outcome. On
/// Android it is the view's haptic feedback. What the user feels follows
/// the device and its settings: none with haptics turned off, or on
/// hardware without them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Haptic {
    /// A selection changed: a picker's value, a segment, a slider's step
    /// (`Haptics.selection()`).
    Selection,
    /// An element collided; the style is its weight (`Haptics.impact`).
    Impact(HapticImpact),
    /// A task ended (`Haptics.notification`).
    Notification(HapticNotification),
}

/// How the performance monitor shows ([`Command::PerfMonitorMode`], TS:
/// `setFpsMode`'s argument: `"expanded"`, `"collapsed"`, `"hidden"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PropEnum)]
#[non_exhaustive]
pub enum FpsMode {
    /// The whole panel: the readings and the frame-cost trace.
    #[default]
    Expanded,
    /// A small pill with the frame rate only, colored by the frame budget.
    Collapsed,
    /// Nothing on screen; it still measures (`perfStats()`, the log).
    Hidden,
}

/// The weight of an impact ([`Haptic::Impact`], TS: `Haptics.impact`'s
/// argument: `"light"` … `"rigid"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PropEnum)]
#[non_exhaustive]
pub enum HapticImpact {
    /// A small, light element.
    Light,
    /// A moderate element.
    Medium,
    /// A large, heavy element.
    Heavy,
    /// A soft, flexible element.
    Soft,
    /// A hard, inflexible element.
    Rigid,
}

/// How a task ended ([`Haptic::Notification`], TS: `Haptics.notification`'s
/// argument: `"success"`, `"warning"`, `"error"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PropEnum)]
#[non_exhaustive]
pub enum HapticNotification {
    /// It succeeded.
    Success,
    /// It produced a warning.
    Warning,
    /// It failed.
    Error,
}

/// The status bar's look.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusBarStyle {
    /// The platform's default for the appearance.
    #[default]
    Default,
    /// Light content (for dark backgrounds).
    Light,
    /// Dark content (for light backgrounds).
    Dark,
}

impl StatusBarStyle {
    /// The style of a TS `StatusBarForeground` (`"auto"`, `"light"`,
    /// `"dark"`).
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "auto" => Some(Self::Default),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }
}

/// What the status bar shows.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct StatusBarConfig {
    /// Content color.
    pub style: StatusBarStyle,
    /// Hidden.
    pub hidden: bool,
    /// Animate the change.
    pub animated: bool,
}

/// A status bar setting: what it sets; the fields it leaves out keep the
/// settings below it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct StatusBarSetting {
    /// Content color.
    pub style: Option<StatusBarStyle>,
    /// Hidden.
    pub hidden: Option<bool>,
    /// Animate the change.
    pub animated: Option<bool>,
}

/// The setting of the content's color alone (`.status_bar(StatusBarStyle::Light)`).
impl From<StatusBarStyle> for StatusBarSetting {
    fn from(style: StatusBarStyle) -> Self {
        Self::default().foreground(style)
    }
}

impl StatusBarSetting {
    /// Sets the content's color.
    pub const fn foreground(mut self, style: StatusBarStyle) -> Self {
        self.style = Some(style);
        self
    }

    /// Hides or shows the bar.
    pub const fn hidden(mut self, hidden: bool) -> Self {
        self.hidden = Some(hidden);
        self
    }

    /// Animates the change to this setting.
    pub const fn animated(mut self, animated: bool) -> Self {
        self.animated = Some(animated);
        self
    }

    /// The app's default (`nsh.json` `"statusBar"`): `{ "foreground":
    /// "auto" | "light" | "dark", "hidden": bool }`, both optional. What it
    /// cannot read, an unknown key or a value of a form it does not know,
    /// is left out and the rest applies: a bundle made by a newer NSH keeps
    /// its setting on an older runtime.
    pub fn from_json(value: &crate::JsonValue) -> Self {
        Self::from_json_lenient(value).0
    }

    /// [`StatusBarSetting::from_json`], with what it left out
    /// (`foreground: "dim" is not "auto", "light" or "dark"`), which the
    /// toolchain warns of (a newer NSH's, or a typo).
    pub fn from_json_lenient(value: &crate::JsonValue) -> (Self, Vec<String>) {
        let mut setting = Self::default();
        let mut ignored = Vec::new();
        let Some(object) = value.as_object() else {
            ignored.push(format!(
                "{value} is not an object ({{ \"foreground\": \"light\", \"hidden\": false }})"
            ));
            return (setting, ignored);
        };
        for (key, v) in object {
            match key.as_str() {
                "foreground" => match v.as_str().and_then(StatusBarStyle::from_name) {
                    Some(style) => setting.style = Some(style),
                    None => ignored.push(format!(
                        "foreground: {v} is not \"auto\", \"light\" or \"dark\""
                    )),
                },
                "hidden" => match v.as_bool() {
                    Some(hidden) => setting.hidden = Some(hidden),
                    None => ignored.push(format!("hidden: {v} is not true or false")),
                },
                other => ignored.push(format!("unknown key `{other}`")),
            }
        }
        (setting, ignored)
    }

    /// This setting over `below`.
    pub fn over(self, below: Self) -> Self {
        Self {
            style: self.style.or(below.style),
            hidden: self.hidden.or(below.hidden),
            animated: self.animated.or(below.animated),
        }
    }
}

/// How a dialog button looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DialogButtonStyle {
    /// A regular button.
    #[default]
    Default,
    /// The cancel button.
    Cancel,
    /// A destructive action.
    Destructive,
}

/// A dialog button.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DialogButton {
    /// Label.
    pub text: String,
    /// Look.
    pub style: DialogButtonStyle,
}

/// An alert, or with `sheet` an action sheet.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AlertDialogRequest {
    /// Echoed in the answer.
    pub id: u32,
    /// Title.
    pub title: Option<String>,
    /// Message.
    pub message: Option<String>,
    /// Buttons, or the sheet's options.
    pub buttons: Vec<DialogButton>,
    /// Tapping outside (or the back button) dismisses it.
    pub cancelable: bool,
    /// An action sheet rather than an alert.
    pub sheet: bool,
    /// A text field in the alert (never in an action sheet); its text comes
    /// back with the answer as `value`. Platforms whose alert has no text
    /// field show the alert without one and answer without `value`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<DialogInput>,
}

/// The text field of a [`Dialog`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
#[non_exhaustive]
pub struct DialogInput {
    /// The text it starts with.
    pub text: String,
    /// Shown while it is empty.
    pub placeholder: Option<String>,
    /// The starting text is selected when the field takes the focus, so
    /// typing replaces it.
    pub select_all: bool,
    /// While it is empty, every button but the cancel ones is disabled,
    /// and return chooses nothing.
    pub required: bool,
}

impl DialogInput {
    /// A text field starting with `text`.
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    /// Shown while it is empty.
    pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    /// Selects the starting text when the field takes the focus.
    pub fn select_all(mut self, select_all: bool) -> Self {
        self.select_all = select_all;
        self
    }

    /// Disables every button but the cancel ones while it is empty.
    pub fn required(mut self, required: bool) -> Self {
        self.required = required;
        self
    }

    /// Whether `button` can be pressed while the field holds `text`: a
    /// cancel button always, the others unless the field is required and
    /// empty.
    pub fn enables(&self, button: &DialogButton, text: &str) -> bool {
        !self.required || !text.is_empty() || button.style == DialogButtonStyle::Cancel
    }
}

/// The button return chooses in a dialog: its last regular one (an alert's
/// default button), `None` without one.
pub fn dialog_default_button(buttons: &[DialogButton]) -> Option<usize> {
    buttons
        .iter()
        .rposition(|b| b.style == DialogButtonStyle::Default)
}

/// A non-style property of a host node.
#[derive(Debug, Clone, PartialEq, HostProps)]
pub enum Prop {
    /// `component`: which registered native component a `<native>`
    /// element is (set once, before it is mounted).
    #[prop(js = "component", internal)]
    Component(Arc<str>),
    /// `componentSlot`: this view holds the JSX a Rust component's host got
    /// for slot `name` (created by the generated glue).
    #[prop(js = "componentSlot", internal)]
    ComponentSlot(Arc<str>),
    /// `componentRender`: this view holds what the app's function of a
    /// Rust component's render prop rendered for a key (the prop, U+001F,
    /// the key; made by the generated glue on `JsEvent::Render`).
    #[prop(js = "componentRender", internal)]
    ComponentRender(Arc<str>),
    /// A property of a registered native component (`$name` from JS):
    /// any JSON value, `None` to remove it.
    ComponentProp(Arc<str>, Option<crate::JsonValue>),
    /// A property of a registered native component bound to an animated
    /// value (`$name` from JS given an animated value): the platform pushes
    /// the value to the component on every frame it changes. `None` unbinds
    /// it; a value set with [`Prop::ComponentProp`] while bound is kept and
    /// sent once it is unbound.
    ComponentPropBinding(Arc<str>, Option<crate::animation::NodeId>),
    /// A prop of a Rust component's host, decoded in the JS call into the
    /// prop's Rust type ([`crate::element::PropSpec::decode`]); `None` resets it
    /// to its default.
    RustProp(&'static str, Option<crate::element::AnyValue>),
    /// `source` (shaders): the WGSL defining `fn shade(uv: vec2f) -> vec4f`,
    /// the color of each point of the box (`uv` 0..1 from the top left;
    /// straight sRGB with alpha), which reads `nsh.size`, `nsh.time`,
    /// `nsh.scale` and its `struct Uniforms` as `uniforms`, and an effect's
    /// or transition's pictures (`sample_content`, `sample_from`, ...).
    /// An effect without one draws its children as they are; a transition
    /// without one runs its `fallback`.
    #[prop(js = "source", on = SHADER, shared)]
    ShaderSource(Option<Arc<str>>),
    /// A compiled shader, as Rust sets it (TS sets `source`).
    Shader(Option<crate::shader::Shader>),
    /// A GPU view's renderer, as Rust sets it (`gpu_view().renderer(…)`;
    /// TS names a registered one, [`Prop::Component`]); `None`: none.
    GpuRenderer(Option<crate::gpu::GpuSource>),
    /// The element whose frame the view's follows along its parent's main
    /// axis, as Rust sets it (`View::follow`, `core/follow.rs`); `None`
    /// follows nothing.
    Follow(Option<crate::element::FollowTarget>),
    /// How a view that follows an element moves when it follows another
    /// one (`View::follow_transition`); `None` jumps there.
    FollowTransition(Option<crate::LayoutTransition>),
    /// `sharedElement`: the view is the element of this key. A view that
    /// comes in the commit that releases another one with the same key
    /// starts at the frame that one showed at and moves to its own
    /// (`View::shared_element`, `core/shared.rs`); `null` is none.
    #[prop(js = "sharedElement")]
    SharedElement(Option<std::sync::Arc<str>>),
    /// `sharedBounds`: the view is the container of this key, whose
    /// content differs at its two ends: it pairs and moves as a
    /// `sharedElement` does, its content crossfading with its pair's and
    /// its corners going from its pair's to its own
    /// (`View::shared_bounds`, `core/shared.rs`); `null` is none.
    #[prop(js = "sharedBounds")]
    SharedBounds(Option<std::sync::Arc<str>>),
    /// `sharedScope`: the scope of the shared element keys on the view and
    /// in it (the nearest one set wins, scopes do not nest): two views pair,
    /// and a hero page or an `ios={{ zoomTransition }}` page finds its
    /// source, only with the same key in the same scope; the page's own
    /// scope is theirs (`View::shared_scope`, `core/shared.rs`); `null` is
    /// none (keys pair as when no scope is set).
    #[prop(js = "sharedScope", on = ALL | SCREEN)]
    SharedScope(Option<std::sync::Arc<str>>),
    /// `sharedTransition`: how a shared element moves from its pair's
    /// frame, as a layout animation's phase (`{ type, duration, stiffness,
    /// damping, mass, bezier }`); `null`: ease in and out over 300ms.
    #[prop(js = "sharedTransition", with = crate::js::host_values::shared_transition, reset = Prop::SharedTransition(None), ts = "LayoutAnimationAnimation | null")]
    SharedTransition(Option<crate::LayoutTransition>),
    /// `sharedResize`: how a shared element's content follows its bounds
    /// while they move: `"layout"` (the default) lays it out at both ends
    /// and moves each view in it from one layout to the other with them,
    /// `"clip"` keeps the layout of where it is going and clips it to them,
    /// `"scale"` scales that layout to them (`View::shared_resize`,
    /// `core/shared.rs`).
    #[prop(js = "sharedResize")]
    SharedResize(SharedResize),
    /// `uniforms` (shaders): the values of the members of the shader's
    /// `struct Uniforms`, by name: numbers, colors, lists of them (vectors,
    /// arrays of `vec4f`) and animated values, which move it natively.
    #[prop(js = "uniforms", on = SHADER)]
    Uniforms(crate::shader::ShaderUniforms),
    /// `paused` (shaders): its clock (`nsh.time`) stands still.
    #[prop(js = "paused", on = SHADER, shared)]
    ShaderPaused(bool),
    /// `progress` (shader effects): `nsh.progress`, a number or an animated
    /// value, which moves it natively.
    #[prop(js = "progress", on = EFFECT)]
    ShaderProgress(crate::shader::ShaderProgress),
    /// `maxSampleOffset` (shader effects and transitions): how far beyond
    /// the box, in points, the shader draws and its pictures reach.
    #[prop(js = "maxSampleOffset", on = EFFECT | TRANSITION)]
    MaxSampleOffset(Points),
    /// `renderScale` (`<Shader>`): the fraction of the device's pixels per
    /// point its frames are rendered at (above 0, at most 1; 1 by default),
    /// stretched over the box. Layout, presses and the children are as
    /// they are.
    #[prop(js = "renderScale", default = 1.0, min = 0, max = 1, on = FILL)]
    ShaderRenderScale(f32),
    /// `frameRate` (`<Shader>`): caps how often a time-driven shader
    /// redraws, in frames per second. By default it follows the display.
    #[prop(js = "frameRate", on = FILL)]
    ShaderFrameRate(f32),
    /// `value` (shader transitions): a string, number or boolean; when it
    /// changes, the transition runs (not for the first one).
    #[prop(js = "value", on = TRANSITION, shared)]
    TransitionValue(Option<crate::shader::TransitionKey>),
    /// `duration` (shader transitions): how long one runs, in milliseconds
    /// (300 by default).
    #[prop(js = "duration", on = TRANSITION)]
    TransitionDuration(Option<f32>),
    /// `fallback` (shader transitions): what runs without a `source`.
    #[prop(js = "fallback", on = TRANSITION)]
    TransitionFallback(TransitionFallback),
    /// `transitionShader` (pages and dialogs): `{ source, uniforms,
    /// duration }`, a shader the page or dialog comes and goes through
    /// (the lower side `sample_from`, the upper `sample_to`) instead of its
    /// `animation`, for `duration` milliseconds (350 by default).
    #[prop(js = "transitionShader", on = SCREEN | MODAL)]
    TransitionShader(Option<crate::shader::NavShaderSpec>),
    /// `src`: a URL, `asset:/path`, or an imported asset.
    #[prop(js = "src", on = IMAGE, shared)]
    Source(Option<ImageSource>),
    /// `horizontal`: scrolls sideways.
    #[prop(js = "horizontal", on = SCROLL | LIST)]
    Horizontal(bool),
    /// Scrolling behavior of a scroll view or list.
    #[prop(nested)]
    Scroll(ScrollProp),
    /// `scrollbar`: the scroll indicator shows (default true), or the
    /// app's built-in bar of a theme (an object, `nsh/base`'s
    /// `ScrollbarTheme`). A multiline input's is its text's.
    #[prop(js = "scrollbar", with = crate::js::host_values::scrollbar, reset = Prop::Scrollbar(ScrollbarSetting::Shown), ts = "boolean | import(\"nsh/base\").ScrollbarTheme", on = SCROLL | LIST | INPUT)]
    Scrollbar(ScrollbarSetting),
    /// `refreshing`: the pull-to-refresh spinner shows.
    #[prop(js = "refreshing", on = SCROLL | LIST)]
    Refreshing(bool),
    /// Number of items of a list.
    #[prop(js = "count", internal)]
    Count(u32),
    /// `estimatedItemSize`: the size of items not measured yet, in points (default
    /// 50).
    #[prop(js = "estimatedItemSize", default = Points(50.0), on = LIST)]
    EstimatedItemSize(Points),
    /// The recycling slot (or the role) of a list cell, set once by the
    /// runtime.
    #[prop(js = "slot", with = crate::js::host_values::slot, internal)]
    Slot(CellSlot),
    /// `numColumns`: items per row (vertical lists).
    #[prop(js = "numColumns", default = 1, min = 1, on = LIST)]
    Columns(u32),
    /// The items of a list changed: `removed` at `at` became `inserted`
    /// (precedes the new `Count`).
    #[prop(js = "splice", with = crate::js::host_values::splice, internal)]
    Splice(u32, u32, u32),
    /// The items of a keyed list changed: rows kept, moved, inserted and
    /// removed, each row that stays keeping its cell (precedes the new
    /// `Count`). Set by the runtime's lists.
    ListDiff(std::rc::Rc<crate::list_diff::ListDiff>),
    /// `inverted`: laid out from the end, item 0 last (chat style); starts scrolled
    /// to the end and keeps its distance from the end as content changes.
    #[prop(js = "inverted", on = LIST)]
    Inverted(bool),
    /// `maintainVisibleContentPosition`: with `autoscrollToBottomThreshold`, a list
    /// (not inverted) at the end of its content, or within that many points of it,
    /// stays at the end as the content grows or the viewport shrinks (a reply
    /// streaming into its last item); scrolled further up, it keeps the visible
    /// content where it is. Items inserted above the visible ones never move them.
    /// With `animated`, an end that moves away by a large step at once (a card or
    /// chart appearing in the last item) is followed by an animated scroll whose
    /// target keeps up with the end; small steps (text streaming in) follow at
    /// once as without it.
    #[prop(js = "maintainVisibleContentPosition", with = crate::js::host_values::visible_content, reset = Prop::FollowEnd(None, false), ts = "{ autoscrollToBottomThreshold?: number; animated?: boolean }", on = LIST)]
    FollowEnd(Option<Points>, bool),
    /// `alignment`: where the list rests; `bottom` for a chat in reading order
    /// (an inverted list ignores it).
    #[prop(js = "alignment", on = LIST)]
    ListAlignment(ListAlignment),
    /// `stickyHeaderIndices`: items that stick to the start while scrolled past
    /// (one column, not inverted).
    #[prop(js = "stickyHeaderIndices", with = crate::js::host_values::sticky, reset = Prop::StickyIndices(Vec::new()), on = LIST)]
    StickyIndices(Vec<u32>),
    /// `stickyHeaderOffset`: how far from the start of the viewport sticky
    /// items stick, as CSS `position: sticky`'s `top` (negative: partly out
    /// of view); the content scrolls under the space before them.
    #[prop(js = "stickyHeaderOffset", with = crate::js::host_values::sticky_offset, reset = Prop::StickyOffset(Points(0.0)), ts = "number | AnimatedNode", on = LIST)]
    StickyOffset(Points),
    /// `stickyHeaderOffset` as an animated value: sticky items stick that
    /// far from the start of the viewport, following the value (below a
    /// header that moves); the platforms read it as they pin.
    StickyOffsetNode(Option<crate::animation::NodeId>),
    /// `viewport`: `"parent"` lays the list out at its full length in its
    /// parent and renders the rows near the viewport of the scroll view
    /// around it, which scrolls it (a page of headers and lists); `"own"`
    /// (default) scrolls it in a scroll view of its own. Fixed when the
    /// list is made.
    #[prop(js = "viewport", on = LIST)]
    ListViewport(ListViewport),
    /// Canonical row coverage of a native virtual list's source projection.
    ListSourceRows(Option<Arc<crate::ListSourceRows>>),
    /// `contentStyle`: padding and gaps of the content.
    #[prop(js = "contentStyle", on = LIST)]
    ListContent(ListContentStyle),
    /// `contentClass`: padding and gaps of the content as classes (`p-*`,
    /// `gap-*`); `contentStyle` wins over them (set by the runtime).
    ListContentClass(Box<str>),
    /// `viewabilityConfig`: when items count as viewable.
    #[prop(js = "viewabilityConfig", on = LIST)]
    Viewability(Viewability),
    /// How close to the end `onLoadMore` fires, in viewports.
    #[prop(js = "loadMoreThreshold", default = 1.0, internal)]
    LoadMoreThreshold(f32),
    /// How close to the start `onLoadMoreAtStart` fires, in viewports.
    #[prop(js = "loadMoreAtStartThreshold", default = 1.0, internal)]
    LoadMoreAtStartThreshold(f32),
    /// The item index a list cell now renders (set by the runtime after
    /// each bind, in the same batch as the cell's new content).
    #[prop(js = "cellIndex", internal)]
    CellIndex(u32),
    /// `scrollValue`: an animated value fed with the scroll offset (main axis), for
    /// scroll-linked effects.
    #[prop(js = "scrollValue", with = crate::js::host_values::scroll_value, reset = Prop::ScrollValue(None), ts = "AnimatedValue", on = SCROLL | LIST)]
    ScrollValue(Option<crate::animation::NodeId>),
    /// `pullValue`: an animated value fed with how far a vertical scroll
    /// view is pulled past its top (0 at rest, growing with the pull; the
    /// room kept above the content while it refreshes), for an app's own
    /// pull-to-refresh indicator.
    #[prop(js = "pullValue", with = crate::js::host_values::pull_value, reset = Prop::PullValue(None), ts = "AnimatedValue", on = SCROLL | LIST)]
    PullValue(Option<crate::animation::NodeId>),
    /// `pan`: drags drive these animated values (points) on the UI thread.
    #[prop(js = "pan", with = crate::js::host_values::pan, reset = Prop::PanValues(None, None), ts = "{ x?: AnimatedValue; y?: AnimatedValue }")]
    PanValues(
        Option<crate::animation::NodeId>,
        Option<crate::animation::NodeId>,
    ),
    /// `value`: the text, controlled by JS.
    #[prop(js = "value", on = INPUT, shared)]
    Value(String),
    /// `defaultValue`: the initial text.
    #[prop(js = "defaultValue", once, on = INPUT)]
    DefaultValue(String),
    /// `placeholder`: shown while the input is empty.
    #[prop(js = "placeholder", on = INPUT, shared)]
    Placeholder(String),
    /// The placeholder's color (Rust components; TS sets the
    /// `placeholderColor` style key or `placeholder:text-*`).
    PlaceholderColor(Option<Color>),
    /// `masked`: the text is hidden (passwords).
    #[prop(js = "masked", on = INPUT)]
    Secure(bool),
    /// `keyboardType`: the keyboard layout.
    #[prop(js = "keyboardType", on = INPUT)]
    KeyboardType(KeyboardType),
    /// `keyboardAppearance` (iOS): the keyboard's light or dark look;
    /// Android's keyboards follow the system's theme.
    #[prop(ios = "keyboardAppearance", on = INPUT)]
    KeyboardAppearance(KeyboardAppearance),
    /// `returnKeyType`: the label of the return key.
    #[prop(js = "returnKeyType", on = INPUT)]
    ReturnKeyType(ReturnKeyType),
    /// `autoCapitalize`: automatic capitalization (default `"sentences"`).
    #[prop(js = "autoCapitalize", on = INPUT)]
    AutoCapitalize(AutoCapitalize),
    /// `autoCorrect`: the system's corrections (default true).
    #[prop(js = "autoCorrect", default = true, on = INPUT)]
    AutoCorrect(bool),
    /// `multiline`: several lines; return inserts a line break.
    #[prop(js = "multiline", on = INPUT)]
    Multiline(bool),
    /// `maxLength`: the most characters the user can enter, counted as
    /// Unicode code points on every platform (an emoji such as 😀 is one).
    /// A longer paste goes in cut to what fits, never inside a character
    /// such as an emoji with its skin tone.
    #[prop(js = "maxLength", on = INPUT)]
    MaxLength(Option<u32>),
    /// `readonly`: the user can select and copy the text but not change it.
    #[prop(js = "readonly", on = INPUT)]
    Readonly(bool),
    /// `submitBehavior`: what return does: `"submit"` (reports
    /// `onSubmit`, keeps the focus), `"blurAndSubmit"` (also
    /// unfocuses), `"newline"` (inserts a line break; multiline inputs
    /// only). Default: `"blurAndSubmit"` for one line, `"newline"` for
    /// several. A multiline input that submits still takes line breaks
    /// from Shift+Return or Option / Alt+Return on desktops.
    #[prop(js = "submitBehavior", on = INPUT)]
    SubmitBehavior(Option<SubmitBehavior>),
    /// `pasteBehavior`: what a paste does: `"insert"` (default) inserts its
    /// text, `"report"` inserts nothing; `onPaste` reports what was pasted
    /// either way. Decided natively when the user pastes.
    #[prop(js = "pasteBehavior", on = INPUT)]
    PasteBehavior(PasteBehavior),
    /// `pasteMaxSize`: the largest pasted file read, in bytes; a larger
    /// one reaches `onPaste` in `tooLarge`, its name, type and size only,
    /// so the app can tell the user. Decided natively when the user
    /// pastes, before the file is read where the platform says its size.
    /// Default: every file is read.
    #[prop(js = "pasteMaxSize", on = INPUT)]
    PasteMaxSize(Option<u64>),
    /// `autoFocus`: focused when it appears.
    #[prop(js = "autoFocus", on = INPUT, shared)]
    AutoFocus(bool),
    /// `selectTextOnFocus`: the whole text is selected when the input takes
    /// the focus (a click, Tab, `focus()`, `autoFocus`). Decided natively as
    /// the focus arrives; a click that drags, extends (Shift) or selects
    /// words (double click) keeps the user's selection.
    #[prop(js = "selectTextOnFocus", on = INPUT)]
    SelectTextOnFocus(bool),
    /// `caret`: the caret is drawn (default true; `false` hides it).
    #[prop(js = "caret", default = true, on = INPUT)]
    Caret(bool),
    /// `inputAccessoryViewID`: the `nativeID` of an `InputAccessoryView`
    /// (`nsh/ios`) shown over the keyboard while the input has focus.
    #[prop(ios = "inputAccessoryViewID", on = INPUT)]
    InputAccessoryViewId(Option<Box<str>>),
    /// `nativeID`: names the view for others: an input accessory's for
    /// `inputAccessoryViewID`, a scroll view's for the embedding app's
    /// `watchScroll`.
    #[prop(js = "nativeID")]
    NativeId(Option<Box<str>>),
    /// The highlight of an input's or a selectable text's selection (Rust
    /// components; TS sets the `selectionColor` style key or
    /// `selection:bg-*`).
    SelectionColor(Option<Color>),
    /// An input's caret (Rust components; TS sets the `caretColor` style
    /// key or `caret-*`).
    CaretColor(Option<Color>),
    /// `autoComplete` (iOS: also `textContentType`): what an input holds, for
    /// autofill (React Native's values, e.g. "username", "current-password",
    /// "new-password", "one-time-code", "email", "tel", "postal-code", "cc-number",
    /// "off").
    #[prop(js = "autoComplete", ios = "textContentType", on = INPUT)]
    AutoFill(AutoFill),
    /// `selectedRange`: the controlled selection (UTF-16 units; `end` defaults to
    /// `start`, a caret).
    #[prop(js = "selectedRange", with = crate::js::host_values::selection, once, ts = "{ start: number; end?: number }", on = INPUT)]
    Selection(u32, u32),
    /// `keyboardDismissMode`: whether dragging dismisses the keyboard.
    #[prop(js = "keyboardDismissMode", on = SCROLL | LIST)]
    KeyboardDismissMode(KeyboardDismissMode),
    /// Touch handling of the view and its children (React Native
    /// semantics), which wins over the style's `pointerEvents` unless
    /// `auto`. Set by the core (a tooltip's overlay), never by JS.
    PointerEvents(PointerEvents),
    /// `hitSlop`: extends the touch area beyond the bounds.
    #[prop(js = "hitSlop", with = crate::js::host_values::hit_slop, reset = Prop::HitSlop(EdgeInsets::default()), ts = "number | Partial<Edges>")]
    HitSlop(EdgeInsets),
    /// Where a link goes (`nsh/base`'s `Link` sets its `href`, `TextView`
    /// its links' URL on their span), carried to the platform as data: a
    /// terminal draws the text inside the view as a hyperlink to it, and a
    /// span's is recorded in its block's text
    /// (`AttributedText::link_hrefs`).
    /// Set by the link components, never by JS.
    Href(Option<Arc<str>>),
    /// `panActivation`: the view's touch responder waits for a pan that the
    /// platform activates past an offset on one axis (and fails past one on
    /// the other), deciding on the main thread so the scroll views around
    /// it keep the touches until then.
    #[prop(js = "panActivation")]
    PanActivation(Option<crate::props::PanActivation>),
    /// Whether native pans may start or update their bound values. Rust
    /// components use this to retain gesture state across permission changes.
    PanEnabled(bool),
    /// A vertical pan cooperates with descendant scroll views on iOS:
    /// scrolling consumes the drag until its top, then the pan follows.
    PanScrollHandoff(bool),
    /// An Android bottom sheet with detents shares a drag with its vertical scroll view.
    #[doc(hidden)]
    SheetScrollHandoff(bool),
    /// Internal (components): the view is `nsh-base`'s `ContextMenu`
    /// trigger. The web gives it the context menu of a link inside it,
    /// which a plain view's `onContextMenu` leaves to the browser.
    #[doc(hidden)]
    ContextMenuTrigger(bool),
    /// Internal (components): scales a fitted canvas's natural size by
    /// its resolved font size over this reference font size.
    #[doc(hidden)]
    CanvasFontSize(Points),
    /// `activeStyle`: the style while pressed (and not disabled), over the
    /// view's style; applied natively, no JS round trip.
    ActiveStyle(Option<std::rc::Rc<StylePatch>>),
    /// `hoverStyle`: the style while a pointer is over the view (and it is
    /// not disabled).
    HoverStyle(Option<std::rc::Rc<StylePatch>>),
    /// `focusStyle`: the style while the view has focus (and is not
    /// disabled).
    FocusStyle(Option<std::rc::Rc<StylePatch>>),
    /// `disabledStyle`: the style while `disabled`, over every other state's.
    DisabledStyle(Option<std::rc::Rc<StylePatch>>),
    /// `selectedStyle`: the style while `accessibilityState.selected` (a
    /// `Button`'s `selected`), and not disabled.
    SelectedStyle(Option<std::rc::Rc<StylePatch>>),
    /// `checkedStyle`: the style while `accessibilityState.checked` (true,
    /// not mixed: a checkbox's, a switch's, a radio's), and not disabled.
    CheckedStyle(Option<std::rc::Rc<StylePatch>>),
    /// `indeterminateStyle`: the style while `accessibilityState.checked`
    /// is mixed (a checkbox's `indeterminate`), and not disabled.
    IndeterminateStyle(Option<std::rc::Rc<StylePatch>>),
    /// `expandedStyle`: the style while `accessibilityState.expanded` (a
    /// `Popover`'s or `Menu`'s trigger while its popup is open), and not
    /// disabled.
    ExpandedStyle(Option<std::rc::Rc<StylePatch>>),
    /// `pressedStyle`: the style while `accessibilityState.pressed` (true,
    /// not mixed: a toggle button that is on), and not disabled. Not
    /// `activeStyle`, a press in progress.
    PressedStyle(Option<std::rc::Rc<StylePatch>>),
    /// `focusWithinStyle`: the style while the keyboard focus is on the
    /// view or a view inside it (an overlay's content counting as inside
    /// the view it is in), and it is not disabled.
    FocusWithinStyle(Option<std::rc::Rc<StylePatch>>),
    /// `focusVisibleStyle`: the style while the view has focus and shows
    /// it (`focus-visible:`: the keyboard moved the focus there, or it is
    /// an input that edits), and it is not disabled.
    FocusVisibleStyle(Option<std::rc::Rc<StylePatch>>),
    /// The states a part of a control shows its classes and state styles
    /// as its control has them ([`crate::tailwind::state`] bits: `checked`,
    /// `indeterminate`, `disabled`): a switch's thumb styled `checked:`
    /// while the switch is on. They tell screen readers nothing and take no
    /// presses away: the control announces and handles them. Set by
    /// components (`Interactive::project_checked`, `project_indeterminate`,
    /// `project_disabled`), never by JS.
    ProjectedStates(u16),
    /// The group whose press a part of a control shows as its own (`None`:
    /// none): its `active:` classes and active style apply while that
    /// group around it is pressed, as the platform reports the group's
    /// press (a switch's thumb while the switch is held). Set by components
    /// (`Interactive::project_group_active`), never by JS.
    ProjectedActive(Option<&'static str>),
    /// The boolean `data-*` attributes a part of a component shows, by
    /// name without `data-` and sorted: its `data-<name>:` classes apply,
    /// and with `group` the `group-data-<name>:` classes inside it (a
    /// calendar's day at the start of a range, `data-range-start`). They
    /// tell screen readers nothing. Set by components
    /// (`Interactive::project_data`), never by JS.
    ProjectedData(Box<[&'static str]>),
    /// `headerStyle` of a page: `backgroundColor`, `color` (the title's) and
    /// `tintColor` (the buttons') of its header.
    HeaderStyle(Option<std::rc::Rc<StylePatch>>),
    /// `headerClass` of a page: the header's colors as classes (`bg-*`,
    /// `text-*`, `tint-*`); `headerStyle` wins over them.
    HeaderClass(Box<str>),
    /// A page header's colors as typed styles lowered as classes are (Rust:
    /// `Screen::header_style_with`), in place of `headerClass`;
    /// `headerStyle` wins over them. Set by components, never by JS.
    #[prop(reset = Prop::HeaderClassList(None))]
    HeaderClassList(Option<std::rc::Rc<crate::tailwind::ClassList>>),
    /// The surface lays out right to left (on the root, from the user's
    /// language).
    #[prop(js = "layoutDirectionRtl", internal)]
    LayoutDirection(bool),
    /// The app's appearance (on the root, from `nsh.json` and
    /// `setColorScheme`).
    #[prop(js = "appearance", internal)]
    Appearance(crate::platform::Appearance),
    /// The surface's keyboard shortcuts (on the root, from `nsh/keymap`):
    /// the whole table, mounted as [`crate::MountItem::Keymap`].
    Keymap(std::sync::Arc<crate::keymap::Keymap>),
    /// Padding added to the style's own (safe areas, the keyboard), in
    /// points on the physical edges; set by components
    /// (`Element::inset_padding`), never by JS.
    InsetPadding(EdgeInsets),
    /// Margin added to the style's own (an inset margin), in points on the physical edges; set by
    /// components.
    InsetMargin(EdgeInsets),
    /// `class`: Tailwind CSS classes (`"flex-row gap-2 p-4 bg-white
    /// dark:bg-zinc-900"`), resolved natively. Later classes win over earlier ones;
    /// `style` wins over both.
    #[prop(js = "class")]
    Class(Box<str>),
    /// `classList`: classes applied while their value is truthy (`{ "opacity-50":
    /// busy() }`).
    #[prop(js = "classList", with = crate::js::host_values::class_list, reset = Prop::ClassList(Vec::new()), ts = "Record<string, boolean | null | undefined>")]
    ClassList(Vec<Box<str>>),
    /// The app's Tailwind theme (JSON, on the root).
    #[prop(js = "tailwindTheme", with = crate::js::host_values::tailwind_theme, internal)]
    TailwindTheme(Box<str>),
    /// The theme of Rust components (`nsh.json` `theme`, JSON), on the
    /// root.
    #[prop(js = "uiTheme", with = crate::js::host_values::ui_theme, internal)]
    UiTheme(Box<str>),
    /// The distance overlays without a `margin` keep from the window's
    /// edges (`setSnapToWindowMargin`), on the root.
    #[prop(js = "snapToWindowMargin", with = crate::js::host_values::snap_to_window_margin, internal)]
    SnapToWindowMargin(Points),
    /// An image option.
    #[prop(nested)]
    Image(ImageProp),
    /// `delayLongPress`: milliseconds before a press becomes a long press (default
    /// 500).
    #[prop(js = "delayLongPress", min = 0)]
    LongPressDelay(Option<f32>),
    /// `ripple` (Android): the material ripple while pressed.
    #[prop(android = "ripple")]
    Ripple(Option<crate::props::Ripple>),
    /// `elevation` (Android): the material shadow (points), from the view's shape.
    #[prop(android = "elevation")]
    Elevation(Points),
    /// The system material of a backdrop blur (iOS, default `ultraThin`).
    #[prop(ios = "backdropMaterial")]
    BackdropMaterial(crate::BackdropMaterial),
    /// SF Symbol for the iOS Large Content Viewer, with the accessibility label as its title.
    #[prop(ios = "largeContentSymbol")]
    LargeContentSymbol(Option<Arc<str>>),
    /// `ios={{ scrollEdgeElement }}`: the scroll view the view floats over
    /// and the edge of it the view sits at (iOS 26: that scroll view's edge
    /// effect takes its shape from the view); `None`: none.
    #[prop(ios = "scrollEdgeElement")]
    ScrollEdgeElement(Option<crate::element::ScrollEdgeTarget>),
    /// `macos={{ backdrop }}`: the `NSVisualEffectView` material on macOS
    /// (default `popover` / `withinWindow` / `active`; `None`: none).
    #[prop(macos = "backdrop")]
    MacOsBackdrop(Option<crate::MacOsBackdrop>),
    /// `windows={{ backdrop }}`: `{ material: "blur" }` draws the system's blur
    /// of what is behind a transparent window under the view, on Windows 11.
    #[prop(windows = "backdrop")]
    WindowsBackdrop(Option<crate::WindowsBackdrop>),
    /// Set by components that clip inside a parent they do not own the
    /// style of: the view's corners are its parent's, less the parent's
    /// borders, so its clip follows the parent's rounded corners.
    #[prop(js = "parentCorners", internal)]
    ParentCorners(bool),
    /// Set by components whose root holds one view of their own that fills
    /// it: the root is a box of its own even when nothing styles its
    /// layout, rather than laid out through (a holder of the app's JSX is).
    #[prop(js = "ownBox", internal)]
    OwnBox(bool),
    /// An accessibility property.
    #[prop(nested)]
    Accessibility(AccessibilityProp),
    /// `testID`: an identifier for UI tests.
    #[prop(js = "testID")]
    TestId(Option<Arc<str>>),
    /// Internal: the view already stands clear of the software keyboard
    /// (a bottom sheet the keyboard lifts), so `env(keyboard-inset-height)`
    /// reads 0 in it and in its subtree: padding by it there would lift
    /// the content a second time.
    #[doc(hidden)]
    #[prop(reset = Prop::ClearsKeyboard(false))]
    ClearsKeyboard(bool),
    /// `copyText`: what a copy of the text around the view gives in its
    /// place, when the view (or image) is inside a text (an inline
    /// formula's source, an emoji image's character): selecting across it
    /// and copying puts this there. Unset, the view adds nothing to the
    /// copy. A view outside a text and a nested text span ignore it.
    #[prop(js = "copyText")]
    CopyText(Option<Arc<str>>),
    /// `web={{ element }}`: the HTML element the web draws the view or text
    /// as (`"p"`, `"nav"`, `"article"`, ...), for what `role` cannot say;
    /// the other platforms keep the view as it is.
    #[prop(web = "element")]
    WebElement(Option<WebElement>),
    /// `windowDrag` (desktops): pressing the view drags the window, as its
    /// title bar would (double-clicking maximizes it); `false` keeps a part
    /// of a draggable view clickable. The nearest view that sets it
    /// decides; text fields and views with press or touch handlers inside
    /// a draggable view stay clickable without it.
    #[prop(desktop = "windowDrag")]
    WindowDrag(Option<bool>),
    /// `windowControl` (desktops): the view of a title bar the app draws
    /// acts as one of the system's window buttons (minimize, maximize,
    /// close): the platform hit-tests it as that button and carries out its
    /// press.
    #[prop(desktop = "windowControl")]
    WindowControl(Option<crate::desktop::WindowControl>),
    /// `windowResize` (desktops): pressing the view resizes a frameless
    /// window by that edge or corner.
    #[prop(desktop = "windowResize")]
    WindowResize(Option<crate::desktop::ResizeEdge>),
    /// `tooltip`: a hint about the view, shown above it on the desktops
    /// while the pointer rests on it (after half a second) until the
    /// pointer leaves or presses it, never on touch screens; it never takes
    /// the pointer. The element is shown as it is; a `Tooltip` of
    /// `nsh/base` is the tooltip itself, with its placement, delay and
    /// events. Text alone is no element: it shows nothing and logs a
    /// warning (it goes in a `Tooltip`).
    #[prop(js = "tooltip", with = crate::js::host_values::tooltip, reset = Prop::Tooltip(TooltipContent::None), ts = "JSX.Element")]
    Tooltip(TooltipContent),
    /// `dragValue`: the view is a drag source carrying this value to the
    /// drop destinations of the app (`onDrop`): any value but `null` and
    /// `undefined`, which make it none; JS's is kept as its JSON value. A
    /// pointer drags once it moved 4 points, a finger after a long press,
    /// so a press and a scroll still work; Escape cancels the drag
    /// (`crate::drag`).
    #[prop(js = "dragValue", with = crate::js::host_values::drag_value, reset = Prop::DragValue(None), ts = "unknown")]
    DragValue(Option<crate::drag::DragValue>),
    /// `dragPreview`: what follows the pointer while the view is dragged,
    /// its top left corner at the pointer, over everything and taking no
    /// touches (an element JS made). Without it nothing follows: the
    /// source's `data-dragging:` classes show the drag.
    #[prop(js = "dragPreview", with = crate::js::host_values::drag_preview, reset = Prop::DragPreview(None), ts = "JSX.Element")]
    DragPreview(Option<NodeId>),
    /// `canDrop`: whether the drop destination takes a drag's value, asked
    /// once per drag (`crate::drag::CanDrop`). Without it, it takes every
    /// value.
    #[prop(js = "canDrop", with = crate::js::host_values::can_drop, reset = Prop::CanDrop(None), ts = "(value: unknown) => boolean")]
    CanDrop(Option<crate::drag::CanDrop>),
    /// `focusable`: whether the view is a stop of the keyboard focus (Tab,
    /// on the platforms that move it between views): `true` makes any view
    /// one, whether or not it takes presses (a chart or a slider in a
    /// pressable card, which takes its keys while focused); `false` leaves
    /// a view that takes presses to the pointer (a backdrop that closes a
    /// popover). Unset, the views that take presses are stops.
    #[prop(js = "focusable")]
    Focusable(Option<bool>),
    /// `pointerLock`: requests relative pointer lock on this view while `true`. Pressing Escape always releases lock immediately.
    #[prop(js = "pointerLock", on = VIEW)]
    PointerLock(bool),
    /// `captureKeys`: the hardware keys this view or a focused descendant
    /// consumes before native defaults run: `"none"`, `"all"`, or the
    /// canonical keystrokes (`"mod+k"`, `"shift+tab"`) it takes. Decided
    /// from mounted props; eligible app shortcuts and focused native
    /// inputs keep their keys. Omitting it restores `"none"`.
    #[prop(js = "captureKeys", reset = Prop::KeyCapture(crate::KeyCapture::None))]
    KeyCapture(crate::KeyCapture),
    /// Expand long presses in a selectable view to detected phone numbers, email addresses, dates and addresses.
    #[prop(ios = "detectSelectionData")]
    DetectSelectionData(bool),
    /// `selectable` of a view: the texts in it share one selection, as a
    /// browser page's do ([`crate::selection`]); texts with
    /// `selectable={false}` stay out of it, a selectable view inside
    /// another is part of the outer one.
    #[prop(js = "selectable", on = VIEW, shared)]
    SelectableView(bool),
    /// `contextMenu` of a selectable view: the menu of its selection, plain
    /// items and separators only. Unset keeps each native platform's own
    /// selection menu (Copy, Select All, Look Up, Share…, or the desktops'
    /// secondary-click menu; the web keeps the browser's menu); set to a
    /// list, the app's items replace the system menu entirely, with no
    /// automatic item merged in. An empty list shows no menu, for an app
    /// drawing its own bar of actions over the selection from
    /// `onSelectionChange`'s `pageBounds`, while the highlight, the handles,
    /// copying, `clearSelection()`, `selectAll()` and `onSelectionChange`
    /// stay. Copy and Select All roles act on the selection with the system's
    /// labels; other roles, submenus, shortcuts and check marks are left out. A
    /// chosen item is reported as the root's [`EventKind::Menu`] with its
    /// id, as a menu's.
    #[prop(js = "contextMenu", on = VIEW, with = crate::js::host_values::context_menu, reset = Prop::ContextMenu(None), ts = "import(\"nsh/desktop\").MenuItem[]")]
    ContextMenu(Option<Vec<crate::desktop::MenuItem>>),
    /// The text continues the text before it in document order (a long
    /// line's next wrapped part): a selection's copy joins the two with
    /// nothing between them, and a double or triple click selects across
    /// them ([`crate::selection`]). Set by components
    /// (`Element::continues_text`), never by JS.
    ContinuesText(bool),
    /// Every line a selectable view that mounts only those in view shows
    /// ([`crate::selection::SelectionDocument`]). Set by components
    /// (`Element::__selection_document`), never by JS.
    #[doc(hidden)]
    SelectionDocument(Option<crate::selection::SelectionDocument>),
    /// The line of its area's document a text shows. Set by components
    /// (`Element::__document_line`), never by JS.
    #[doc(hidden)]
    DocumentLine(Option<u32>),
    /// The view's children take its own position among its siblings
    /// (`first:`, `last:`, `odd:`, `even:`, `only:`), not theirs among
    /// its children: a node that only wraps its content. Set by
    /// components (`Element::__pass_position`), never by JS.
    PassPosition(bool),
    /// The view's `onContextMenu` is a fallback: a secondary click on it
    /// goes to the nearest view around it that listens, when one does,
    /// as an app's menu around a component with a built-in one (a rich
    /// editor's edit menu). Kept in the core, not mounted. Set by
    /// components (`Element::__context_menu_fallback`), never by JS.
    ContextMenuFallback(bool),
    /// `allowFontScaling`: follow the system text size (default true).
    #[prop(js = "allowFontScaling", default = true, on = TEXT | INPUT)]
    AllowFontScaling(bool),
    /// `maxFontSizeMultiplier`: the upper bound of the system scale (0 is none).
    #[prop(js = "maxFontSizeMultiplier", min = 0, on = TEXT | INPUT)]
    MaxFontSizeMultiplier(f32),
    /// `textSource`: the original source of this text. Local segment ranges are
    /// UTF-16 offsets; source offsets are absolute UTF-8 byte offsets. The core
    /// validates ranges against the flattened text before using them.
    #[prop(js = "textSource", with = crate::js::host_values::text_source, reset = Prop::TextSource(None), ts = "{ id: string; offset: number; segments?: never } | { id: string; offset?: never; segments: { start: number; end: number; sourceStart: number; sourceEnd: number; kind: \"literal\" | \"replacement\" }[] }", on = TEXT)]
    TextSource(Option<Arc<crate::TextSource>>),
    /// `adjustsFontSizeToFit`: shrink the font until the text fits its lines
    /// (`numberOfLines`) and box.
    #[prop(js = "adjustsFontSizeToFit", on = TEXT)]
    AdjustsFontSizeToFit(bool),
    /// `minimumFontScale`: how far `adjustsFontSizeToFit` shrinks at most (0..1).
    #[prop(js = "minimumFontScale", min = 0, max = 1, on = TEXT)]
    MinimumFontScale(f32),
    /// `pinch`: two-finger pinches drive `scale` natively.
    #[prop(js = "pinch", with = crate::js::host_values::pinch, reset = Prop::PinchValue(None), ts = "{ scale?: AnimatedValue }")]
    PinchValue(Option<crate::animation::NodeId>),
    /// `rotation`: two-finger rotations drive `angle` (degrees) natively.
    #[prop(js = "rotation", with = crate::js::host_values::rotation, reset = Prop::RotationValue(None), ts = "{ angle?: AnimatedValue }")]
    RotationValue(Option<crate::animation::NodeId>),
    /// A screen option.
    #[prop(nested)]
    Screen(ScreenProp),
    /// A modal option.
    #[prop(nested)]
    Modal(ModalProp),
    /// An overlay option.
    #[prop(nested)]
    Overlay(OverlayProp),
    /// `<headeritem slot>`.
    #[prop(js = "headerSlot", internal)]
    HeaderSlot(HeaderSlot),
    /// A property of a native control (web view, video), or `disabled`.
    #[prop(nested)]
    Native(NativeProp),
}

/// Where a web view loads from.
#[derive(Debug, Clone, PartialEq)]
pub enum WebSource {
    /// Nothing.
    None,
    /// A URL (`src`).
    Uri(Arc<str>),
    /// HTML, with the URL relative links resolve against.
    Html {
        /// The page.
        html: Arc<str>,
        /// Base URL.
        base_url: Option<Arc<str>>,
    },
}

/// A property of a native control.
#[derive(Debug, Clone, PartialEq, HostProps)]
pub enum NativeProp {
    /// `disabled` (any element): ignores presses (no press feedback either),
    /// applies `disabled:` classes, disables controls, and screen readers
    /// say it is disabled (its accessibility state).
    #[prop(js = "disabled")]
    Disabled(bool),
    /// What a web view or video loads, as Rust sets it (TS sets `src`,
    /// `html` and `baseUrl`).
    Source(WebSource),
    /// `src` of a web view or video: the URL it loads.
    #[prop(js = "src", on = WEBVIEW | VIDEO, shared)]
    Src(Option<Arc<str>>),
    /// `poster` (videos): an image shown until the video's first frame is ready.
    #[prop(js = "poster", on = VIDEO)]
    Poster(Option<Arc<str>>),
    /// `html` (web views): the page to show instead of loading `src`.
    #[prop(js = "html", on = WEBVIEW)]
    Html(Option<Arc<str>>),
    /// `baseUrl` (web views): the URL the relative links of `html`
    /// resolve against.
    #[prop(js = "baseUrl", on = WEBVIEW)]
    BaseUrl(Option<Arc<str>>),
    /// `allowOrigin` (web views): one more origin this web view may show and
    /// navigate to besides `webview.hosts`, for an origin known only while
    /// the app runs: `scheme://host[:port]`, `http` or `https`, matched
    /// exactly ([`crate::access::WebOrigin`]). It needs
    /// `"runtimeOrigin": true` in `capabilities.webview`; another value or
    /// no grant is refused with a message and the web view has none. Set
    /// with `src` in the same render, it applies to that `src`; changed
    /// later, it applies from the next navigation. Other web views and
    /// the windows a page opens do not have it.
    #[prop(js = "allowOrigin", on = WEBVIEW)]
    AllowOrigin(Option<Arc<str>>),
    /// `allowNavigation` (web views): the hosts this web view may show and
    /// navigate to, narrower than `webview.hosts`: the same host patterns
    /// (`*`, `*.example.com`, a host name), and an empty list refuses every
    /// web page ([`crate::access::WebHosts`]). The platform refuses any
    /// other `http` or `https` page before its request is made and reports
    /// `onError` with `ERR_ACCESS_DENIED` and the `url`. It never widens
    /// the app's grant. A list with a pattern that does not read is refused
    /// with a message and the web view is not narrowed.
    #[prop(js = "allowNavigation", on = WEBVIEW)]
    AllowNavigation(Option<Vec<Arc<str>>>),
    /// `injectedJavaScript` (web views): runs after each page loads.
    #[prop(js = "injectedJavaScript", on = WEBVIEW)]
    InjectedJavaScript(Option<Arc<str>>),
    /// `injectedJavaScriptBeforeContentLoaded` (web views): runs before each page's
    /// own scripts.
    #[prop(js = "injectedJavaScriptBeforeContentLoaded", on = WEBVIEW)]
    InjectedJavaScriptBefore(Option<Arc<str>>),
    /// `userAgent` (web views): the browser's user agent string.
    #[prop(js = "userAgent", on = WEBVIEW)]
    UserAgent(Option<Arc<str>>),
    /// `scrollable`: the user can scroll it (default true).
    #[prop(js = "scrollable", default = true, on = WEBVIEW | SCROLLING)]
    Scrollable(bool),
    /// `javaScriptEnabled` (web views): pages run scripts (default true).
    #[prop(js = "javaScriptEnabled", default = true, on = WEBVIEW)]
    JavaScriptEnabled(bool),
    /// `allowsBackForwardNavigationGestures` (iOS web views; desktop ones on
    /// macOS, with two-finger trackpad swipes): swipe back and forward.
    #[prop(
        ios = "allowsBackForwardNavigationGestures",
        desktop = "allowsBackForwardNavigationGestures",
        on = WEBVIEW
    )]
    BackForwardGestures(bool),
    /// `incognito` (web views): the page's website data (cookies, storage,
    /// the cache) lives only as long as the web view, apart from the app's
    /// other web views; on Android, where every web view shares the app's
    /// cookies and storage, it loads without the HTTP cache and saves no
    /// form data. Read when the web view is made; a later change is ignored
    /// (with a warning): render a new element to change it.
    #[prop(js = "incognito", on = WEBVIEW)]
    Incognito(bool),
    /// `zoomable` (web views): the person can pinch to zoom the page, also
    /// past the scale limits of its viewport (Android's built-in zoom with
    /// no on-screen buttons, WebKit ignoring the viewport's scale limits on
    /// iOS, magnification on macOS). False keeps each platform's own
    /// behavior: Android and macOS do not zoom, iOS zooms as far as the
    /// page's viewport allows, WebView2 (Windows) zooms by default. Read
    /// when the web view is made, as `incognito`.
    #[prop(js = "zoomable", on = WEBVIEW, shared)]
    Zoomable(bool),
    /// The URL schemes a web view serves from the app (Rust's
    /// `WebView::url_scheme`). Read when the web view is made, as
    /// `incognito`.
    UrlSchemes(Vec<crate::web_resource::WebUrlScheme>),
    /// Internal: the web view has an `on_download` or
    /// `on_download_pending` listener, so it must hold its downloads for
    /// the core (which chooses automatic versus manual from the
    /// listeners). Without either listener the platform keeps its own
    /// download behavior.
    #[doc(hidden)]
    #[prop(internal, reset = NativeProp::DeferDownloads(false))]
    DeferDownloads(bool),
    /// `paused` (videos): playback is paused.
    #[prop(js = "paused", on = VIDEO, shared)]
    Paused(bool),
    /// `muted` (videos): no sound.
    #[prop(js = "muted", on = VIDEO)]
    Muted(bool),
    /// `volume` (videos): 0..1.
    #[prop(js = "volume", default = 1.0, on = VIDEO)]
    Volume(f32),
    /// `rate` (videos): the playback speed.
    #[prop(js = "rate", default = 1.0, on = VIDEO)]
    Rate(f32),
    /// `repeat` (videos): plays again from the start at the end.
    #[prop(js = "repeat", on = VIDEO)]
    Repeat(bool),
    /// How a video fits its box (`objectFit`, a Rust `resize_mode`).
    #[prop(reset = NativeProp::VideoResizeMode(ResizeMode::Contain))]
    VideoResizeMode(ResizeMode),
    /// `controls` (videos): the platform's playback controls.
    #[prop(js = "controls", on = VIDEO)]
    Controls(bool),
    /// `progressUpdateInterval` (videos): milliseconds between `onProgress` events
    /// (250 by default).
    #[prop(js = "progressUpdateInterval", default = 250.0, on = VIDEO)]
    ProgressInterval(f32),
    /// `audioSession` (videos): what the sound does to the rest of the
    /// device's audio while it plays (`"default"` when unset: the app's
    /// audio settings).
    #[prop(
        js = "audioSession",
        reset = NativeProp::AudioSession(crate::AudioSession::Default),
        on = VIDEO
    )]
    AudioSession(crate::AudioSession),
    /// `source` (`<PluginSurface>`): JS source code compiled locally inside the guest sandbox.
    #[prop(js = "source", on = PLUGIN_SURFACE, shared)]
    PluginSource(Option<String>),
    /// `contentHash` (`<PluginSurface>`): optional 64-hex SHA-256 digest (optional `sha256:` prefix); when non-empty, verified against `source` and used for local compilation caching.
    #[prop(js = "contentHash", on = PLUGIN_SURFACE)]
    ContentHash(Option<String>),
    /// `limits` (`<PluginSurface>`): per-VM memory, stack, and CPU time ceilings.
    #[prop(js = "limits", on = PLUGIN_SURFACE)]
    PluginLimits(Option<crate::space_bridge::PluginSurfaceLimits>),
    /// Parent-only media scope resolved by the embedding host for this plugin instance.
    #[prop(js = "mediaScope", on = PLUGIN_SURFACE)]
    MediaScope(Option<String>),
}

/// A static subtree decoded once and created whole by each
/// [`Op::CreateTemplate`]: host elements with their props (styles
/// included), and raw text, in document order (preorder), the root first.
///
/// Hidden, as [`Op::CreateTemplate`] and [`TemplateProp`] are: what the JS
/// renderer sends the core, no API to build on.
#[doc(hidden)]
#[derive(Debug, Default)]
pub struct Template {
    nodes: Vec<TemplateNode>,
}

/// One node of a [`Template`].
#[derive(Debug)]
struct TemplateNode {
    /// The index of its parent in the template (`None`: the root).
    parent: Option<u32>,
    /// What it is.
    content: TemplateContent,
}

/// What a [`TemplateNode`] is.
#[derive(Debug)]
enum TemplateContent {
    /// A host element.
    Element {
        /// Its tag.
        tag: Tag,
        /// Its props, in the order they are set.
        props: Vec<TemplateProp>,
    },
    /// A raw text node.
    Text(String),
}

/// A prop of a [`Template`]'s element, as the op setting it carries it.
#[doc(hidden)]
#[derive(Debug)]
pub enum TemplateProp {
    /// Its `style`: the style and the declarations it was built from
    /// ([`Op::SetStyle`]).
    Style(Box<Style>, StylePatch),
    /// Another prop ([`Op::SetProp`]).
    Prop(Prop),
}

impl Template {
    /// An empty template.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends an element under node `parent` (`None` for the root, which
    /// must come first); returns its index.
    ///
    /// # Panics
    /// When `parent` is not a node already in the template, or a second
    /// root is added.
    pub fn push_element(&mut self, parent: Option<u32>, tag: Tag, props: Vec<TemplateProp>) -> u32 {
        self.push(parent, TemplateContent::Element { tag, props })
    }

    /// Appends a raw text node under node `parent`; returns its index
    /// (panics as [`Template::push_element`] does).
    pub fn push_text(&mut self, parent: u32, text: String) -> u32 {
        self.push(Some(parent), TemplateContent::Text(text))
    }

    fn push(&mut self, parent: Option<u32>, content: TemplateContent) -> u32 {
        let index = self.nodes.len() as u32;
        match parent {
            Some(p) => assert!(p < index, "a template node's parent comes before it"),
            None => assert!(index == 0, "a template has one root, its first node"),
        }
        self.nodes.push(TemplateNode { parent, content });
        index
    }

    /// Each node's parent, by its index (`None`: the root), and its tag
    /// (`None`: raw text), the root first.
    pub fn nodes(&self) -> impl Iterator<Item = (Option<u32>, Option<Tag>)> + '_ {
        self.nodes.iter().map(|node| {
            let tag = match node.content {
                TemplateContent::Element { tag, .. } => Some(tag),
                TemplateContent::Text(_) => None,
            };
            (node.parent, tag)
        })
    }

    /// How many nodes an instance creates.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether the template has no node.
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Calls `f` with each op an instance whose root is `id` stands for,
    /// in the order they apply: each node's creation and props, then
    /// the inserts that link the subtree (all detached until its root is
    /// inserted). `false` (and no call) when the ids would pass
    /// `u32::MAX`.
    pub fn for_each_op(&self, id: NodeId, mut f: impl FnMut(Op)) -> bool {
        let fits = u32::try_from(self.nodes.len().saturating_sub(1))
            .ok()
            .and_then(|i| i.checked_mul(2))
            .and_then(|d| id.checked_add(d))
            .is_some();
        if !fits {
            return false;
        }
        let id_of = |i: usize| id + 2 * i as u32;
        for (i, node) in self.nodes.iter().enumerate() {
            let node_id = id_of(i);
            match &node.content {
                TemplateContent::Element { tag, props } => {
                    f(Op::Create {
                        id: node_id,
                        tag: *tag,
                    });
                    for prop in props {
                        f(match prop {
                            TemplateProp::Style(style, patch) => Op::SetStyle {
                                id: node_id,
                                style: style.clone(),
                                patch: patch.clone(),
                            },
                            TemplateProp::Prop(prop) => Op::SetProp {
                                id: node_id,
                                prop: prop.clone(),
                            },
                        });
                    }
                }
                TemplateContent::Text(text) => f(Op::CreateText {
                    id: node_id,
                    text: text.clone(),
                }),
            }
        }
        for (i, node) in self.nodes.iter().enumerate() {
            if let Some(parent) = node.parent {
                f(Op::Insert {
                    parent: id_of(parent as usize),
                    child: id_of(i),
                    before: None,
                });
            }
        }
        true
    }
}

/// A mutation produced by the JS renderer.
#[derive(Debug)]
pub enum Op {
    /// The app is a development bundle that takes hot updates: sent before
    /// its first views (`core/hot_focus.rs`).
    #[doc(hidden)]
    TakeHotUpdates,
    /// A hot update runs: sent before the ops of the modules it runs again.
    #[doc(hidden)]
    HotUpdate,
    /// `ref.evaluate(script, { timeout })` of a web view, in order with
    /// the UI's ops: JS promise `call` settles with its result.
    Evaluate {
        /// The web view.
        id: NodeId,
        /// The JS promise's call number.
        call: u32,
        /// The app's script.
        script: String,
        /// How long the script may take to answer.
        timeout: std::time::Duration,
    },
    /// `OffscreenCanvas`'s `convertToBlob`: render `drawing` into an image
    /// ([`crate::canvas::render`]); JS promise `call` settles with its
    /// bytes (a `Uint8Array`) or the failure.
    RenderCanvas {
        /// The JS promise's call number.
        call: u32,
        /// What to render.
        request: Box<crate::canvas::render::RenderRequest>,
    },
    /// What a canvas draws (replaces the previous drawing).
    Draw {
        /// The canvas.
        id: NodeId,
        /// The recorded operations, shared with whoever recorded them: the
        /// core keeps this drawing as it is, without copying it.
        drawing: std::sync::Arc<crate::canvas::Drawing>,
    },
    /// Creates a detached element node.
    Create {
        /// New node id.
        id: NodeId,
        /// Element tag.
        tag: Tag,
    },
    /// Creates a detached static subtree from `template` (the JSX
    /// compiler's `nsh:rt` `template`): node `i` of the template gets id
    /// `id + 2 * i` (JS's ids are even), node 0 being its root. Applies as
    /// the `Create`, `CreateText`, `SetStyle`, `SetProp` and `Insert` ops
    /// it stands for would, in one op whose styles and props were decoded
    /// once for every instance.
    #[doc(hidden)]
    CreateTemplate {
        /// The root's id; the others follow it.
        id: NodeId,
        /// The nodes, shared by every instance (ops stay on the engine
        /// thread, as their styles do).
        template: std::rc::Rc<Template>,
    },
    /// Creates a detached raw text node.
    CreateText {
        /// New node id.
        id: NodeId,
        /// Text content.
        text: String,
    },
    /// Replaces the content of a raw text node.
    SetText {
        /// Text node id.
        id: NodeId,
        /// New content.
        text: String,
    },
    /// Replaces the whole style of a node.
    SetStyle {
        /// Node id.
        id: NodeId,
        /// The new style; boxed because layout styles are large.
        style: Box<Style>,
        /// The declarations `style` was built from, applied again over the
        /// node's class styles.
        patch: StylePatch,
    },
    /// Sets a non-style property.
    SetProp {
        /// Node id.
        id: NodeId,
        /// The property.
        prop: Prop,
    },
    /// Enables or disables an event listener on a node.
    Listen {
        /// Node id.
        id: NodeId,
        /// Event kind.
        event: EventKind,
        /// Whether a handler is attached.
        enabled: bool,
    },
    /// Records whether a component node has any `on…` handler attached
    /// from JS (the presence record `Scope::has_listeners` reads): JS
    /// hosts queue it as they register or drop component handlers, since
    /// their handler table is theirs alone.
    SetListened {
        /// Component node id.
        host: NodeId,
        /// Whether a handler is attached.
        listened: bool,
    },
    /// Inserts (or moves) `child` into `parent` before `before`, or appends.
    Insert {
        /// Parent node id.
        parent: NodeId,
        /// Child node id.
        child: NodeId,
        /// Sibling to insert before; `None` appends.
        before: Option<NodeId>,
    },
    /// Marks detached view `id` the stand-in of an `<Each>` row not
    /// rendered yet, sized like its rendered siblings: the core asks JS to
    /// render the row once the view would be made
    /// ([`crate::element::JsEvent::Rows`]).
    Placeholder {
        /// Node id.
        id: NodeId,
    },
    /// Detaches `child` from `parent`. The child stays alive until released.
    Remove {
        /// Parent node id.
        parent: NodeId,
        /// Child node id.
        child: NodeId,
    },
    /// The JS node was garbage collected: free the node and its native view.
    Release {
        /// Node id.
        id: NodeId,
    },
    /// An animation graph change, forwarded to the platform in order.
    Animation(AnimationOp),
    /// An imperative call on a node's native view.
    Command {
        /// Node id.
        id: NodeId,
        /// The call.
        command: Command,
    },
    /// A call JS made into Rust that runs in order with the UI's ops: a
    /// module function with a context, the start of an `async` function or
    /// member, a method of a component's ref, or the place of a JS call
    /// posted during a synchronous call ([`crate::element::RustCall`]). Never
    /// reaches a platform.
    Rust(crate::element::RustOp),
}

#[cfg(test)]
mod tests {
    use super::{EventKind, TouchEvent, TouchPhase, TouchPoint};
    use crate::geometry::{Point, Points};

    fn pen_move(x: f32, pressure: f32, timestamp: f64) -> TouchEvent {
        let page = Point {
            x: Points(x),
            y: Points(10.0),
        };
        let mut point = TouchPoint {
            id: 1,
            target: 2,
            path: Vec::new(),
            page,
            location: Point {
                x: Points(x - 5.0),
                y: Points(0.0),
            },
            changed: true,
            pointer_type: super::PointerType::Pen,
            pressure,
            tilt_x: 0.0,
            tilt_y: 0.0,
            coalesced: Vec::new(),
            eraser: false,
            barrel: false,
        };
        // A sample the platform merged in, half a step back.
        point.push_coalesced(
            Point {
                x: Points(x - 0.5),
                y: Points(10.0),
            },
            pressure,
            0.0,
            0.0,
            timestamp - 4.0,
        );
        TouchEvent {
            phase: TouchPhase::Move,
            timestamp,
            points: vec![point],
            activated: None,
            modifiers: Default::default(),
        }
    }

    /// Moves merged in one engine turn keep the pen's samples in order:
    /// the earlier event's (its own position last), then the later one's.
    #[test]
    fn merged_moves_keep_their_samples() {
        let mut pending = pen_move(20.0, 0.25, 100.0);
        pending.merge_move(pen_move(30.0, 0.75, 108.0));
        let point = &pending.points[0];
        assert_eq!(point.page.x.0, 30.0);
        let xs: Vec<f32> = point.coalesced.iter().map(|c| c.page.x.0).collect();
        assert_eq!(xs, [19.5, 20.0, 29.5]);
        let times: Vec<f64> = point.coalesced.iter().map(|c| c.timestamp).collect();
        assert_eq!(times, [96.0, 100.0, 104.0]);
        // `location` keeps the target's offset from the surface.
        assert_eq!(point.coalesced[0].location.x.0, 14.5);
        assert_eq!(point.coalesced[1].pressure, 0.25);
    }

    /// Android reads an event's kind by its index in [`EventKind::ALL`], so
    /// `Native.java`'s codes must follow this order: a kind inserted here
    /// and not there makes Android report the kinds after it as others.
    #[test]
    fn androids_event_codes_follow_the_kinds() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../nsh-platform-android/java/com/longbridge/nsh/Native.java"
        );
        let java = std::fs::read_to_string(path).expect("Native.java");
        let codes: std::collections::HashMap<&str, usize> = java
            .lines()
            .filter_map(|line| {
                let rest = line.trim().strip_prefix("static final int ")?;
                let (name, value) = rest.strip_suffix(';')?.split_once(" = ")?;
                Some((name, value.parse().ok()?))
            })
            .collect();
        for (index, kind) in EventKind::ALL.iter().enumerate() {
            let prop = kind.prop_name().trim_start_matches("on");
            let mut name = String::new();
            for (i, c) in prop.chars().enumerate() {
                if c.is_ascii_uppercase() && i > 0 {
                    name.push('_');
                }
                name.push(c.to_ascii_uppercase());
            }
            assert_eq!(
                codes.get(name.as_str()),
                Some(&index),
                "Native.{name} for {kind:?}"
            );
        }
        assert_eq!(
            codes.len(),
            EventKind::ALL.len(),
            "Native.java has codes of no kind"
        );
    }
}
