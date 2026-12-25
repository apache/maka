# Elements and interaction

Every tag is a component in scope (`native-pipeline.md`): the primitives `View`, `Text`, `Scroll`, `Input`, `Overlay`, `Image`,
`List`, `Canvas`, `Shader`, `WebView` and `Video` from `nsh`, `Dialog` (and `NavStack` / `NavPage`) from `nsh/base`,
`InputAccessoryView` from `nsh/mobile`; only `If` and `Each` are globals.

| JSX | Native (Apple) | Notes |
|---|---|---|
| `<View>` | `NshView` (UIView) | `onPress` / `onLongPress` / `onPressDown` / `onPressUp`, `activeStyle` / `hoverStyle` / `focusStyle` / `disabledStyle`, `pan={{x, y}}` + `onPanStart` / `onPanEnd`, `pinch` / `rotation`; `desktop={{ windowDrag }}` (any element: pressing it drags the window; the platforms decide on the main thread from `ViewProps::window_drag`, the nearest view that sets it decides, inputs and views with press / touch handlers nearer than it stay clickable; `nsh/desktop`); `web={{ element }}` (any view or text: the HTML element the web draws it as where `role` cannot say it, `ViewProps::web_element`; headings come from `role="header"` and its level, links from `Link`'s `href`; the other platforms ignore it; [web.md](web.md) "Document elements") |
| `<Text>` | `TextView` (CTFrame) | nested `<Text>` is a span, other elements are inline attachments ([text.md](text.md)); the style keys `numberOfLines` and `textOverflow`, `allowFontScaling`, `maxFontSizeMultiplier`, `adjustsFontSizeToFit` + `minimumFontScale`, the style key `userSelect` (range selection) + `selectionColor` (`selection:bg-*`), `onTextLayout` |
| `<Image src>` | UIView + image CALayer | `src` is a URL or `import img from "./a.png"` (an asset descriptor with its size); the `objectFit` style (`object-*`); `placeholder` (a URL or an asset, shown until the image loads), `blurRadius`, `fadeDuration`; `onLoadStart` / `onProgress` (`loaded` / `total` bytes) / `onLoad` (the source's pixel size) / `onError` / `onLoadEnd`; `tintColor`; animated GIF / WebP / APNG; `Image.getSize(src)` / `Image.prefetch(src)` |
| `<Scroll>` | UIScrollView | `horizontal`, `contentStyle` / `contentClass`, `refreshing` + `onRefresh` (with `refreshIndicator` + `pullValue` for an indicator of the app's own), `scrollValue`, `onScrollEnd`, `keyboardDismissMode`, zooming, see [scrolling-and-lists.md](scrolling-and-lists.md) |
| `<Canvas draw>` | `CanvasView` (drawRect replay) | see [canvas.md](canvas.md) |
| `<Shader source>` | `NshView` + a sublayer with the rendered frame | a WGSL `shade(uv)` drawn under the children; `uniforms`, `paused`; see [shaders.md](shaders.md) |
| `<List each>` | UIScrollView + recycled cells | see [scrolling-and-lists.md](scrolling-and-lists.md) |
| `<Input>` | UITextField / UITextView in a container | `value` / `defaultValue` / `onChange` (`{ value }`) / `onSubmit` / `onFocus` / `onBlur`, `placeholder` (its color: the `placeholderColor` style key, `placeholder:text-*`), `masked`, `keyboardType` (React Native's values: `number-pad` digits only, `decimal-pad`, `numeric` = iOS's decimal pad / Android's signed decimal, `numbers-and-punctuation` = iOS's numbers and punctuation / Android's signed decimal; Android's decimal types take `.` or the locale's own decimal separator (`,` in pt-BR) as the one decimal point, `NumberKeys`, `email-address`, `phone-pad`, `url`), `ios={{ keyboardAppearance }}` (`default` / `light` / `dark`; Android's keyboards follow the system theme), `returnKeyType`, `autoCapitalize`, `autoCorrect`, `multiline`, `maxLength`, `readonly`, `autoFocus`, `selectTextOnFocus` (decided natively as the focus arrives: a plain focusing click selects once the platform's own click tracking ends, keeping a drag's, a Shift-click's or a double click's selection), the `selectionColor` style key (`selection:bg-*`), `submitBehavior` (`submit` / `blurAndSubmit` / `newline`, resolved with `multiline` by `InputConfig::submit()`, which is all platforms read; a multiline input that submits takes no line break from return, but does from Shift / Option / Alt+Return on hardware keyboards, and a return that commits an IME composition never submits), `selectedRange` + `onSelectionChange` (UTF-16 `start` / `end`), `onCaretMove` (where the caret is: `bounds` in the input, `pageBounds` in the root view; "Caret" below), `onPaste` + `pasteBehavior` (what was pasted, and whether the input inserts its text; "Paste" below), `onKeyPress` (`key`: the text, `Backspace`, `Enter`), `onCompositionChange` (`composing`, `text`: an input method's composition as it starts, changes and ends, its end after the `onChange` of the committed text; each platform tracks the composition natively and holds a `value` the app sets during one until it ends, since setting the text would end it and commit the text being composed), `autoComplete` (autofill; `ios={{ textContentType }}` for iOS's names), `caret` (`false` hides the caret), `onContentSizeChange` (the value's size, for growing inputs: reported by the core after any layout that follows a change of the text or the content width, one empty line's for an empty input though it is sized by its placeholder); ref `setSelection(start, end)`, `insertText(text)`, `commitComposition()` (ends the composition as the user's commit would, so a value held for its end applies now: iOS sets the held value, which ends the marked text, or unmarks it and counts UIKit's change callback that finds the known text as no edit; Android drops the composing spans and restarts the input; macOS unmarks after `discardMarkedText`; the web sets the held value or blurs and refocuses the field unreported; Windows `CPS_COMPLETE`, or `CPS_CANCEL` with a held value, which then replaces it; Linux resets the input method and sets a held value) |
| `<NavStack>` / `<NavPage>` | UINavigationController | `createNavStack(routes)`: `push` / `pop` / `popToRoot` / `replace` / `setRoutes` / `remove`; pages keep their state while stacked; on iOS and Android the system header (content below the header UIKit shows: the platform measures it, `Core::set_screen_header`; `title`, `headerLeft` / `headerRight` / `headerTitle` elements, `headerTransparent`, `headerVisible`, `headerBackVisible`, `headerLargeTitle`, `headerBackTitle`, colors from `headerStyle` / `headerClass`, in Rust `header_style_with(|s| ..)`: typed styles in `headerClass`'s place); on the desktops and the web the page's `header` slot (the app's element, which the core places at the top of the page, full width, with the content below it; NSH draws nothing else there); swipe back (`popOnSwipe`: the interactive gesture only); `statusBar` (below); `popOnBack={false}` keeps the user on a page (no swipe; the back buttons and keys send `onBackPress` instead of popping); `onBackPress` is sent on every back press while the app listens; `onDismiss` after the user popped it |
| `<SplitView>` | UISplitViewController | `nsh/base`'s, a Rust component: `sidebar`, `content` (optional: three columns), `detail` slots, each a `NavStack`; `columnVisibility` (`"automatic"` / `"all"` / `"doubleColumn"` / `"detailOnly"`) with `onColumnVisibilityChange({ columnVisibility })`, controlled (what the user shows and the app does not take is shown again, `automatic` aside). On iOS and Mac Catalyst a native component (`SPLIT_VIEW_COMPONENT`) whose columns are the stacks' `UINavigationController`s, collapsed into one compact stack of their pages where the window is horizontally compact; elsewhere a dock area (the sidebar its left dock) of fixed widths, one column at a time where the window is horizontally compact (`horizontalSizeClass()`); see [dock.md](dock.md) "SplitView" |
| `<Dialog>` | presented UIViewController | `open` (default true), `animation`, `onOpen`, `onClose`, `onCancel` (every close attempt), `onOpenChange({ open, reason })` (`"cancel"` / `"backdropPress"` / `"swipe"`); `autoFocus` (default true: on the desktops and the web the core gives an opening dialog's first control the focus; `false` focuses none, Tab moves in); `closeOnEscape` / `closeOnBackdropPress` / `closeOnSwipe` (default true; iOS sheets swipe away, Escape and Android back close natively, then `onCancel` + `onOpenChange({ open: false, reason })` + `onClose`; on iOS, a dismissal by other code (AVKit's close button of a video filling it) is reported as Escape's, `"cancel"`, from `ModalController`'s `viewDidDisappear:`; the renderer keeps a removed dialog's `onClose` until the platform reports it, `dom.rs` `dismissed`); `class` / `style` style the popup (the view holding the children), `backdropClass` / `backdropStyle` add a backdrop part behind it (none otherwise) whose presses are close attempts; `presentation` (iOS: `fullScreen` over a clear background, `pageSheet` / `formSheet` keep the system's sheet background; ignored on Android, the desktops and the web, where a dialog is a transparent layer over the whole window); `detents` / `detent` / `defaultDetent` / `grabber` / `largestUndimmedDetent` / `onDetentChange({ detent })` (iOS sheets: the sheet presentation controller's detents and grabber, the core's `SheetDetent` that `Sheet` shares; ignored elsewhere, where `Sheet` is the app's sheet); a `NavStack` inside a dialog is the dialog controller's child navigation controller; `statusBar` (below); `ios={{ supportedOrientations }}`, `android={{ statusBarTranslucent }}` (otherwise the content starts below the status bar) |
| `<Overlay>` | a `NshView` in the root view (the surface's, or the dialog's around it) | its children on top of that root view, outside the parent's layout and clipping; `anchor` (a ref, `{ x, y }` or `{ origin, size }`), `placement`, `align`, `offset`, `margin`, `onPosition`, `onPressOutside`, `onCancel` ("Overlays" below) |
| `<InputAccessoryView>` | a NshView set as `inputAccessoryView` | `nativeID`; inputs name it with `ios={{ inputAccessoryViewID }}`. A layout root as wide as the window and as tall as its content; the core resolves the id (`InputConfig::accessory`). Renders nothing on Android |
| `<WebView>` | WKWebView (WebKit loaded on first use) | `src` (a URL) or `html` (inline HTML, shown instead of `src`) + `baseUrl`, `injectedJavaScript(BeforeContentLoaded)`, `onMessage` (pages call `window.nsh.postMessage`), `onLoad*`, `onNavigationStateChange`, `onDownload` (iOS/macOS's `WKDownload`, WebKitGTK's session downloads or WebView2's `DownloadStarting` into the app's data directory's `downloads/<id>/`, only with a listener; a Rust `onDownloadPending` listener chooses destinations instead), `incognito` (website data of its own, in memory: each platform makes the web view from its first props, and the core keeps the prop from changing afterwards), Rust's `url_scheme(scheme, handler)` (URL schemes the page loads from the app, `nsh_core::web_resource`: the handler is called on the main thread with a request answered once, from any thread; read when the web view is made, as `incognito`; iOS and macOS `WKURLSchemeHandler` in `nsh-platform-apple`, Linux `webkit_web_context_register_uri_scheme`, Windows WebView2's custom scheme registrations, fixed with the environment, and `WebResourceRequested`; the scheme of the page the app itself opened last is open to the page's navigations without a `webview.hosts` entry, `web_resource::AppPage`, which each of these backends keeps beside its `file://` folder rule); ref: `reload()`, `goBack()`, `goForward()`, `postMessage(data)`, `injectJavaScript(js)`, `load({ src, headers })` (headers on the document request only: `NSMutableURLRequest` + `loadRequest`) |
| `gpuView` (`nsh`'s `gpuView`) | `NshView` + the renderer's frame under the children | a renderer the app's Rust crate registered by name draws the box with wgpu on a render thread; own props, animated props and events as `nativeComponent`'s; see [gpu-views.md](gpu-views.md) |
| `nativeComponent` (`nsh`'s `nativeComponent`) | a `NshView` box filled by the registered component's view; own props may be bound to animated values | see [embedding.md](embedding.md) |
| `<Video>` | AVPlayerLayer / AVPlayerViewController (AVFoundation loaded on first use) | `src` (a URL), `paused`, `muted`, `volume`, `rate`, `repeat`, the `objectFit` style (`object-*`), `controls`, `onLoad` / `onProgress` / `onEnd` / `onBuffer` / `onError`; ref: `seek(seconds)` |

On Android the same elements map to `Box` (ViewGroup), `TextBox`, `ImageBox`, `ScrollBox` (ScrollView), `InputBox` (EditText),
`StackBox` (pages with a Toolbar, predictive back, a flight layer for a `shared` page's heroes), `ModalHost` (a Dialog),
`WebBox` (android.webkit.WebView) and `VideoBox` (MediaPlayer on a TextureView, `VideoControls` in it); both are `WidgetBox`es.
Every host element and `nsh/base` component is typed in `.nsh/types/nsh/types.d.ts` and the declarations of the runtime's
modules and `nsh/base` (made from the Rust tables: `tooling.md`).

**Host props are one definition.** A host prop is a variant of `nsh_core::Prop` (or of the enum it nests: `ScrollProp`,
`NativeProp`, `AccessibilityProp`, ...) with `#[prop(js = "name", ...)]`: `#[derive(HostProps)]` (`nsh_core::js::host`)
derives from it how `nsh-js` decodes the JS value (straight from QuickJS values, no JSON), the default clearing the
prop sets (`HostProps::reset`, also used when a Rust component's render stops setting it) and its declaration: one
interface per element group and platform (`InputHostProps`, `IOSInputHostProps`, ...) that the element types of
`types.d.ts` and `nsh/base`'s components extend. The payload's type decodes itself (`HostValue`;
`#[derive(PropEnum)]` for string unions); `default`, `min` / `max`, `on` (the element groups), `ios` / `android` /
`macos` / `windows` (names inside `ios={{…}}` / `android={{…}}` / `macos={{…}}` / `windows={{…}}`), `with` (a decoder of the whole variant, `js/host_values.rs`), `once`
(not reset) and `internal` (set by the runtime, untyped) cover the rest. **Events** are a table next to it
(`host::EVENTS`): the event, the element groups whose props declare it and its handler's type, one row per payload
(`onLoad` gives an image its size and a video its duration); the handlers join the same interfaces. An event no
element declares (the root's, the runtime's own) is listed in `INTERNAL_EVENTS`; a test checks every `EventKind` is
in one of them.

The iOS host prop `backdropMaterial` selects the system material of a `backdropFilter` blur:
`ultraThin` (default), `thin`, `regular`, `thick`, or `chrome`. Rust uses
`.backdrop_material(BackdropMaterial::Regular)`. The core keeps the prop separately from the style and
projects it into `ViewStyle::backdrop_material` when mounting, as it does Android elevation.

## Primitives only

NSH's runtime provides the primitives and the capabilities; the look of an app is the app's. Styled components are
the app's own: drawn in TSX with views, classes, canvases and native animations, or Rust components in the app's crate
(its UI set, `docs/dev/components.md`), so they look the same on every platform. Do not add platform-styled widgets
(UISwitch / SeekBar wrappers and the like), and do not add styled widgets or compositions of existing primitives to
the runtime (buttons, section lists, touchables, drawers, ...). React Native is a reference for which capabilities
exist, not an API to be compatible with. Components that need core or native support are primitives of their own
(`List`, `Canvas`, `Shader`, `WebView`, `Video`, `Overlay`; in
`nsh/base` `Input`, `NavStack`, `Dialog`; `InputAccessoryView` in `nsh/mobile`). Tags are PascalCase names
of what is in scope: a host element's primitive is imported from its home (`import { View } from "nsh"`) and compiled
in place, a component is imported (`import { Chart } from "app/native"`) or local; lowercase tags are errors
(`native-pipeline.md`).

## Drag and drop inside the app

Any view is a drag source while it has `dragValue` (Rust `.drag_value(..)`) and a drop destination while it listens to
`onDrop`, next to the file-drop props. The core runs the drag from the surface's touches, as it runs overlays'
presses outside (`core/drag.rs`, whose module docs describe it): no platform code, the same on every backend and
headless. A source mounts `Touch` so the platform reports its touches; the destinations' four drag events are raised by the
core and never mounted (Android's `Native.java` still lists their codes, as it lists every kind). `canDrop` is a host prop
holding a JS function (`HostInput::callback`) asked once per drag with `Callback::call_async`; the value of a JS
source is its JSON (`HostInput::json`), carried in `EventPayload::Drag`. `dragPreview` is an overlay the core makes
inside the source, as for `tooltip`, hidden until the drag (`OverlayProp::DragPreview`, which Rust's `drag_preview`
sets on its own overlay). Destinations are hit tested from the last layout on every move and every ~16 ms tick, which
also steps the scroll view or list near whose edge the pointer is.

## WebView downloads

`nsh_core::webview::downloads` owns download sessions, exposed through `nsh_core::webview`. A Rust host registers
`WebView::on_download_pending` for manual decisions, or `on_download` alone for automatic app-data downloads.
Without either listener the platform retains its normal behavior. There is no separate public behavior prop.
`WebDownloadPending` has inherent `accept(impl Into<DownloadDestination>)` and `cancel()` methods;
`WebDownload` has an inherent `cancel()` for an active transfer. Each returns `Answer<Result<(), String>>`.
The private handle binds the original executor, node and download identity; public metadata, clones and unbound
defaults cannot retarget it.

Backends offer a held transfer with internal `DownloadOffer` metadata, report `DownloadProgress`, and report
`DownloadEnd` after their writer stops. They receive `StartDownload { id, staging }` and `CancelDownload { id }`
through `Command::WebViewRequest`. `WebViewReply` acknowledges that command; its request id is separate from the
download id. Backends hold native objects and streams; the common coordinator
decides app-facing `DownloadPending` and `Download` events, destinations, publication and terminal outcomes.

`source` records where the bytes come from: `Transfer` is a held browser response, `Request` a request NSH owns,
`None` metadata after the engine released the response, and `Page` the reserved page-data source. Optional
`method`, `mime_type` and expected `bytes` are observations, not guesses. In particular, a URL-to-method cache
cannot correlate concurrent requests or redirected POSTs to Android's `DownloadListener`.
NSH does not silently re-request a released response.

The start acknowledgement settles acceptance, while `Finished` is emitted only after successful publication.
`Cancelled` carries `CancelReason::{App, Timeout, Teardown, NoListener}`; network and file failures remain
`Failed`. A 60-second offer deadline bounds unanswered manual decisions. The separate 30-second reply deadline
bounds waiting for a command acknowledgement; a missing acknowledgement does not prove that a writer stopped.
The cancellation path therefore retains cleanup ownership until stopping is established, including callbacks
arriving after the UI node is released. A completed destination is never removed by a late cancellation.
Removing the last download listener cancels in-flight sessions with `NoListener` while keeping the WebView mounted.
The commit's final event mask decides this: removing and readding a listener within one turn does not cancel it.
An offer whose URL the app's `webview` grant does not allow (`Access::allows_webview`, skipped for an unrestricted
app and for the page's own content, `data:` and `blob:`, which reaches no host) is refused when it reaches the core:
nothing is staged or offered, the transfer is cancelled and the app hears `Failed` with `ERR_ACCESS_DENIED`. Backends
therefore report the URL of the response actually downloaded, after redirects: the Apple transport (`response.URL`)
and Linux (`offer_of`, the response's URI) do, and the Apple transport also refuses such a redirect before WebKit
requests it. Windows reports `ICoreWebView2DownloadOperation::Uri`, not checked to be the URL after redirects; a web view with
neither download listener nor `defer_downloads` still checks that URL against `webview` capabilities, `allowOrigin`,
`allowNavigation`, its `AppPage` and its loaded `file://` folder scope (`allows_default_download`, allowing page-owned `data:` and
`blob:` content while web views are granted) and cancels and hides WebView2's own download UI when refused.

`DownloadDestination` is an absolute file path with an existing parent; overwrite is opt-in. The core allocates an
owned private sibling staging directory with a nonexistent leaf, accommodating engines that create their output
themselves. Filesystem work runs outside the engine's UI/JS turn. Publication without overwrite must preserve a
destination created in the meantime; replacement happens only on successful completion. Cleanup touches only owned
staging after the producer stops. Expected size checks use the representation written to the file: an encoded
HTTP Content-Length cannot be compared to decoded output without accounting for that difference.
Linux and Android use `renameat2(RENAME_NOREPLACE)` for atomic no-overwrite publication, with an atomic hard-link
fallback only when that operation is unavailable. They never replace this with an existence check followed by an
overwrite-capable rename. Android app storage can reject hard links even when the staged file is writable.

Automatic output remains under the app's `downloads/<id>/<sanitized filename>`. Pending decisions and arbitrary
host destinations stay Rust-only; TSX observes `onDownload` with the widened source, terminal state and diagnostics.
The adapters cover iOS, macOS, Linux, Windows and Android. Browser and native adapter capabilities must be
documented as observed, rather than inferred from shared method signatures.

Android's WebView hands a download to its `DownloadListener` as a URL, a user agent, a `Content-Disposition` and a MIME
type, with the response already released, so `WebDownloads.java` offers it as `Request`: on `StartDownload` it makes
one GET of that URL itself on a thread of its own, with the page's cookies (`CookieManager`, and the response's
`Set-Cookie` back into it), the WebView's user agent, the referrer Chrome's default policy gives, and
`Accept-Encoding: identity`, so the file is the bytes as served. It follows redirects only to what the web view may
show. The listener does not say how the page asked, so the offer has no `method` and a form's POST download is
fetched with a GET. The offer declares no `bytes`: the listener's length is the WebView's response's, maybe
compressed, and the core holds a file to a declared size. A `data:` URL is decoded there, and a `blob:` URL, whose
bytes only the page holds, is offered as `None`. Neither names a file, and the link's `download` attribute does not
reach the listener: the name is the response's `Content-Disposition` one, else `download` with the type's extension.
`StartDownload` is answered once the staging file exists; a running download's `CancelDownload` once its writer
stopped. A transfer still reports its stop after its web view went (the cancel's answer, else `DownloadEnd` failed
with `ERR_NSH_DOWNLOAD_TEARDOWN`), so the staging is cleaned. Commands reach `WebBox.downloadRequest` as Mounter's
command 74, and the platform reports through `Native.downloadOffer`, `downloadProgress`, `downloadEnd` and
`webViewReply`.

WebKit destination callbacks are answered with no destination when a held transfer fails, before releasing the
callback. A failed cancellation keeps its request registered with the detached cleanup sink: a later stop reply
must still clean owned staging after the engine has gone. Neither failure authorizes deleting a published file.

## The main thread never waits for JS

Some callbacks are questions the system wants answered on the spot (may this
text change, may the back button pop, may the sheet close, may this gesture begin, may the web view navigate): they are
answered natively from props mounted beforehand, never by asking JS (blocking the main thread drops frames, can deadlock
and reorders fast input). Events tell JS afterwards. Existing answers: input `maxLength` (`shouldChangeCharactersIn`,
`InputFilter`), `submitBehavior` (`textFieldShouldReturn`, `textView:shouldChangeTextInRange:`, Android's `OnEditorActionListener` and input connection, AppKit's `doCommandBySelector:`), `popOnSwipe` / `popOnBack` (`gestureRecognizerShouldBegin`,
`navigationBar:shouldPopItem:`, Android `wantsBack()`: the `OnBackInvokedCallback` registration, or, where the window dispatches the back key instead (below 13, `enableOnBackInvokedCallback` off), taking the key in `NshView`'s unhandled key listener, before the activity's `onBackPressed`), `closeOnEscape` / `closeOnBackdropPress` / `closeOnSwipe`
(`presentationControllerShouldDismiss`, the dialog's back; on Android also a keyboard's Escape that nothing in the
dialog's window took, `ModalHost`'s `onKeyDown`), `pan` / `pinch` / `hitSlop` / the `pointerEvents` style /
`keyboardShouldPersistTaps` / `panActivation` (recognizers), capabilities (`decidePolicyForNavigationAction`, `shouldOverrideUrlLoading`),
`AlertDialog`'s `closeOnEscape` / `closeOnBackdropPress`. A new capability with such a callback gets a prop (a menu's items, a rule, a flag); what a prop cannot
express is let through and corrected in the event afterwards (a controlled `value` in `onChange`). `BackHandler` is
of that kind: with a listener the press is taken, and JS exits the app when no listener handles it.

One exception, bounded: on macOS a window resize waits up to 16 ms for the engine's layout at the new size, so the
window never grows around stale content (AppKit's zoom animation would otherwise show none of it); an engine that
misses the deadline is not waited for again until it catches up (`docs/dev/macos.md`, Architecture).

## Interaction and the environment

- **State styles** (native, no JS round trip): `activeStyle`, `hoverStyle`, `focusStyle`, `focusVisibleStyle`, `focusWithinStyle`,
  `disabledStyle`, `checkedStyle`, `indeterminateStyle`, `expandedStyle`, `pressedStyle` (and a `Button`'s
  `selectedStyle`) on any view (declared in `StateStyleProps`), the same as the `active:` / `hover:` / `focus:` /
  `focus-visible:` / `focus-within:` / `disabled:` / `selected:` / `checked:` / `indeterminate:` / `aria-expanded:` / `aria-pressed:`
  classes: the core restyles the view while the platform reports it pressed, hovered or focused, while the focus is on
  it or a view inside it (the content of an overlay is inside the view the overlay is in; `docs/dev/styles.md`), and
  while its accessibility state is selected, checked, mixed,
  expanded (a `Popover`'s or `Menu`'s trigger while its popup is open), pressed (a toggle button that is on) or busy; a Rust or JS touch responder stays pressed from its grant until its
  touches end, wherever they go (CSS's `:active` until the button is released: a resize handle dragged off its band
  keeps its `group-active:` look; `Core::hold_pressed`); later
  states win, `disabled` over all (`docs/dev/styles.md`). Press feedback is the app's: the platforms add no fade or
  underlay of their own. Background colors that would be hidden by a gradient replace it (`docs/dev/styles.md`,
  Effects). Safe areas and the keyboard are CSS environment variables in padding and margin
  (`env(safe-area-inset-top)`, `env(keyboard-inset-height)`, `docs/dev/styles.md` "Environment variables"); a view
  with `selectable` makes its texts select together (`text.md` "Selectable views"), and `contextMenu` replaces their
  selection menu with the app's items, or none when empty, so the app can draw its own (`text.md` "Selection menu").
- **Platform modules**: `platform` (`nsh`'s environment, a constant: `os`: `ios` / `android` / `macos` / `windows` / `linux` / `web`, from the platform's
  `Environment::os` (`nsh_engine::Os`; the default is the build's mobile OS, so `nsh test` is iOS); `version` (a string,
  Android's API level), `idiom` (`phone` / `pad` / `mac` / `tv` / `desktop` / `terminal`: `Environment::reported_idiom()`, `terminal` in the terminal idiom, else `desktop` exactly where `Environment::desktop()` holds, else the platform's idiom, so a test's `Os::Linux` + `Idiom::Phone` reports `desktop`), `desktop` (`Environment::desktop()`), `catalyst` (`Os::is_catalyst()`: an iOS build for `target_abi = "macabi"`, in the iPad and the Mac idiom alike), `select` (the OS, then `desktop` / `mobile` by `Environment::desktop()`, `native` (not on the web), `default`); NSH's one definition of desktop (`api-naming.md`): `Environment::desktop()`, a desktop OS, the web in the desktop idiom, or the terminal idiom, which `platform.desktop`, the `desktop` idiom (outside a terminal), `select`'s `desktop` and `desktop={{…}}` all follow; Mac Catalyst is mobile (the iOS backend, `ios={{…}}`, its idiom `pad` or `mac`); `nsh/desktop`'s `isAvailable` is `Os::is_desktop()`, where its window and menu APIs work), `pixelRatio()` (an accessor: the window moving to another screen writes it), `nsh`'s
  `announce(message)` and `setAccessibilityFocus(ref)` (Rust, the node passed as `{ $node: id }`), reactive `screenReaderEnabled()` / `reduceMotion()`. The environment carries `pixelRatio`,
  `screenReader`, `osVersion` and `idiom` (VoiceOver / TalkBack changes are observed natively).
- **`disabled`** on any element applies `disabled:` classes and removes its press, `onAuxClick` and `onContextMenu`
  listeners from what is mounted (no press, no feedback; an auxiliary or secondary click goes on to the nearest enabled
  listener around it).
- **`onMouseEnter` / `onMouseLeave` / `onMouseMove`** (any element; the DOM's `mouseenter` / `mouseleave` / `mousemove`,
  GPUI's `MouseMoveEvent`) tell JS, after the fact, that the mouse came over a view, left it, or moved over it, with or
  without a button down. All three pass a `MouseEvent` (`EventPayload::Mouse`, JS `{ position, pagePosition, modifiers,
  pressedButton }`: the `Point` in the view, its transforms undone, the `Point` in the root view as touches have it, the
  modifier keys as GPUI's `Modifiers`, and the button held down as GPUI's `MouseButton`, `"left"` / `"right"` /
  `"middle"` / `"back"` / `"forward"`, or `null`); `onMouseLeave`'s is where the mouse was last. It also carries the
  DOM `PointerEvent`'s `pointerType` (`"mouse"`, or `"pen"` for a tablet's pen), `pressure` (0 to 1; 0.5 with a button
  down and 0 without on a device that senses none) and `tiltX` / `tiltY` (a pen's tilt in degrees, -90 to 90, else 0). Rust's
  `.on_mouse_enter` / `.on_mouse_leave` / `.on_mouse_move` receive `&MouseEvent`. On the desktops they follow the same
  hover tracking as `hover:` classes: the views along the chain under the mouse (innermost first) whose classes read
  `HOVERED` or that listen to any of the three are the hovered ones, so ancestors hear `onMouseEnter` too, as with CSS
  `:hover` and the DOM's `mouseenter`; a handler alone makes its view take part (`input.rs` `hoverable`, the view's
  mounted event mask), and a view that does not listen gets no event. When the set changes, the views left hear
  `onMouseLeave` from the inside out, then the views entered `onMouseEnter` from the outside in; then the views under
  the mouse and the views around them that listen to `onMouseMove` hear where it is, from the inside out (the move that
  brings the mouse into a view is its first, after its `onMouseEnter`). There is one path for moves: on the desktops and
  the web a drag (a button down) is also a touch (`onTouchMove`, the responder) and its moves reach `onMouseMove` with
  `pressedButton` set, so a view that shows hover-only feedback ignores those; iOS's and Android's hover reports the
  pointer with no button down. A modifier key pressed or released while the mouse rests with no button down is a move to
  where it is with the new modifiers, so a view hears Control or Command come and go under a still mouse (an `Editor`'s
  definition link): Linux from the root's key events, macOS from a local `flagsChanged` monitor (installed once a view
  hears mouse moves), Windows from the modifiers' `WM_KEYDOWN` / `WM_KEYUP`, GPUI from `on_modifiers_changed`, the web
  from `keydown` / `keyup` of `Control`, `Alt`, `Shift` and `Meta` (`nsh.js` `modifiersChanged`). The mouse leaving the
  window (while no button is down on macOS) unhovers everything; on macOS and GPUI hover is picked again after every
  batch (on macOS also after every scroll), so a view removed or moved from under a still mouse hears `onMouseLeave` and
  one that arrives there `onMouseEnter`; on Linux and Windows that waits for the next mouse move. Content updates and
  scrolling pick hover again without making up mouse moves; touches never hover, and touch and pen moves use the touch
  APIs. The web uses the browser's `pointerenter` / `pointerleave` of mice (`nsh.js` `installMouse`) and the root's
  `pointermove` (`mouseMoved`); iOS a `UIHoverGestureRecognizer` per view (iPad pointers, Mac Catalyst's mouse), Android
  the view's hover listener (mice, styluses): there each view is tracked by the system, not along a chain. Android tells a
  view the mouse enters before its parents (`ViewGroup.dispatchHoverEvent` sends a group's children the enter first),
  and the views it enters before those it leaves, so `Mounter` gathers the calls of one dispatch (`hoverBegin` /
  `hoverEnd`, around the outermost `Box`'s `dispatchHoverEvent`) and sends them as the desktops and the DOM order
  them: the leaves, innermost first, then the enters, outermost first, then the moves. The engine
  merges moves (`State::mouse_moves`): the latest per view, delivered at most once per `MOUSE_MOVE_INTERVAL` (8 ms) and
  always before the next other event, so a view hears where the mouse went before it hears it leave; mice report up to
  1000 moves a second, and a crosshair needs one per frame.
- **`onWheel`** (any element; the DOM's `wheel`, GPUI's `ScrollWheelEvent`): a mouse wheel or touchpad scrolled over a
  view. `EventPayload::Wheel` / `WheelEvent { position, page_position, delta, modifiers }`, `delta` a `WheelDelta`
  (`Lines` for notches, `Points` for precise deltas, as GPUI's `ScrollDelta`; positive toward the end, the DOM's sign);
  JS `{ position, pagePosition, delta, deltaMode: "lines" | "points", modifiers }`. The platform decides on the main
  thread, before it scrolls, from the mounted event masks (`input::wheel_listener`): walking out from the view under
  the pointer, the first view that listens hears it; it takes the wheel (no native scroll, Ctrl + wheel zoom or pinch)
  when no scroll view (nor a multiline field on Windows / GPUI, nor a hosted widget scrolling itself on Linux / macOS)
  is nearer or is the listener itself, and, when its `panActivation` names one axis (`PanActivation::axis`), the
  wheel goes along that axis or Ctrl is held (`input::wheel_along`); otherwise the scroll views around it take it. A listening scroll view, or a listener around one, only observes. One scroll
  stays where it went, as a scroll view's does (`input::WheelLatch`, every backend's `wheel_event`): a view that took
  it keeps the rest of it wherever the pointer goes, a trackpad gesture from its first move through the system's
  momentum (macOS, GPUI), steps while they keep coming (`WHEEL_LATCH`; mouse notches along their axis, a touchpad's
  whichever way they turn; Linux until the touchpad scroll stops); and a scroll a scroll view has started is not
  taken over by a listener that comes under the pointer meanwhile, which only observes it. There is no
  `preventDefault`: events reach JS after the fact, so the rule is what is mounted, as with `onContextMenu`. Linux
  `scroll_event`, macOS `scroll_event` (momentum included; a gesture going on still ends), Windows `input::wheel`
  (`WM_MOUSEWHEEL` notches as lines of 16 points), GPUI `events.rs` (GPUI's `ScrollDelta` unit), the web `nsh.js`
  `wheelEvent` (`DOM_DELTA_PAGE` as points of the viewport's height), Android `Mounter.wheel` (a mouse's `ACTION_SCROLL`
  at the window's root, before a view gets it: notches as lines, `AXIS_VSCROLL` with its sign turned; `Native.wheelTarget`
  routes it through the shared `WheelLatch`; a touchpad's two-finger scroll is a finger's drag there and raises none).
  iOS and the terminal raise none.
- **`onPinch`** (any element; GPUI's `PinchEvent` / `on_pinch`): a touchpad pinched over a view.
  `EventPayload::Pinch` / `PinchEvent { position, page_position, delta, phase, modifiers }`, `delta` the change of scale
  since the last event (a `Percentage`, as GPUI's), `phase` a `PinchPhase` (`"start"`, `"move"`, `"end"`, as touches').
  Decided as `onWheel` is (`input::wheel_listener`, with the views that pinch natively, `transforms`, in place of the
  scroll views) and kept from the pinch's start to its end (`input::WheelLatch`, one per surface): macOS
  `magnifyWithEvent:` (`input.rs` `pinch_event`), Linux GDK's touchpad pinch (its absolute scale turned into changes),
  GPUI's `PinchEvent` (`touchpad_pinch`; its Linux deltas change the absolute scale), the web Safari's `gesturestart` /
  `gesturechange` / `gestureend` (`nsh.js` `pinchEvent`). Windows and the other browsers report a touchpad pinch as
  Ctrl + wheel, which `onWheel` hears, so they raise no `onPinch`.
- **`onMouseUp`** (any element): a mouse button was released over it or a view inside it (the DOM's `mouseup`):
  `button` names it (`"left"`, `"right"`, `"middle"`, `"back"`, `"forward"`), with `position`, `pagePosition` and
  `modifiers` (`EventPayload::Mouse`, `MouseEvent`; Rust `.on_mouse_up`). The primary button's release also
  reports `onPressUp`. The desktops (Win32, AppKit, GDK and the GPUI backend), the terminal and the web walk out from
  the view under the pointer, as a move does, and every listener hears it; iOS and Android never report it (an iPad
  or Android mouse included). On macOS a Control-click's release is the secondary button's (`"right"`), as its press
  is; a right click's release
  is what completes it, so an app that waits for it can open its menu without a timer or a press guess. Only a release
  over the view (or a view inside it) is reported: the event has no pointer capture, so a release after the pointer
  leaves the view or the window is not heard. The headless
  driver's `rightClick` and the desktop test agents (Linux's included) release the secondary button too.
- **`onAuxClick`** (host views; the DOM's `auxclick`): a non-primary mouse button was pressed and released within the
  10-point Euclidean `PRESS_SLOP` without an existing action taking either transition (`EventKind::AuxClick`,
  `EventPayload::AuxClick(AuxClickEvent)`, `AuxClickButton`; Rust `Interactive::on_aux_click`). Tracked per
  `(surface, pointer, button)` by `nsh_core::input::AuxClickTracker` (and `nsh.js`'s `auxDown` / `auxMove` / `auxUp` on
  the web, including W3C chorded `pointermove` transitions) so overlapping non-primary buttons never clobber each other
  and primary clicks never participate. Existing context-menu handling (`onContextMenu`, macOS Control-click, native
  field/selection/link menus), link middle-click navigation, and back/forward mouse navigation keep priority; if either
  press or release is consumed, the sequence ends without `onAuxClick`. Crossing `PRESS_SLOP`, losing pointer capture
  (`WM_CAPTURECHANGED`, `GrabBroken`, `pointercancel`), window deactivation (`WM_ACTIVATE(WA_INACTIVE)`,
  `windowDidResignKey`, GTK `is-active` false, GPUI window deactivation, `window` `blur`, TUI `Focus(false)` or
  modal/menu opening), or removing the pressed view (including during `onMouseUp`) cancels the sequence irreversibly.
  When valid, `onAuxClick` fires **after** `onMouseUp`, bubbling inside out from the nearest live view shared by the
  press and release hit paths to enabled listening ancestors (`DISABLED_OFF` unmounts `AuxClick`). Named buttons
  (`"right"`, `"middle"`, `"back"`, `"forward"`) omit `nativeButton` in JS; extra buttons report
  `{ button: "other", nativeButton }` / `AuxClickButton::Other(u32)`: Web DOM `e.button >= 5` (browsers report
  Control-click with primary button `0`, so it never emits `onAuxClick` on the web), macOS AppKit `OtherMouse*`
  `buttonNumber >= 5` (`RightMouse*` is classified by event type rather than `buttonNumber`; unconsumed Control-click
  emits `"right"`), and Linux GDK4 `ButtonEvent::button() >= 10` (`2` middle, `3` right, `4..=7` X11 wheel buttons
  ignored, `8` back, `9` forward).
  Win32 and GPUI have a closed 5-button model (no `Other`), TUI `crossterm` reports `Middle` and `Right`, and iOS /
  Android do not emit `onAuxClick` in v1. Headless `rightClick` and `press({ button })` emit `onAuxClick` after
  `onMouseUp` when unconsumed.
- **`onContextMenu`** (any element): the secondary button was pressed over a view (a right click; Control-click on
  macOS, in GPUI on macOS too; the browser's `contextmenu`), or a context menu was asked for without a pointer (below). The platform
  decides on the main thread from the mounted event masks, walking out from the view under the pointer: the first
  view that listens hears it (`EventPayload::ContextMenu`, the same shape: `position` in it, `pagePosition` in its
  root view, which is where `Menu.popup` takes its point, and the `modifiers`); a text field nearer, or selectable
  text with an edit menu of its own (Windows, GPUI, the web), shows that menu instead and the app hears nothing.
  JS cannot cancel the system's menu after the fact (the main thread never waits for JS), so the rule is what is
  mounted. iOS: a `UITapGestureRecognizer` for the secondary button per listening view (iPad pointers, Mac
  Catalyst's mouse). Android: a mouse's secondary button down (`Mounter.contextClick`, at the surface's and each
  modal's root before the touch is dispatched), as Android's own views open their context menu; nothing else hears
  that gesture, a text field (`InputBox`) or a web view (`WebBox`) on the way keeps it for its own menu, and where
  no view listens it is a touch as before.
  On touchscreens a menu belongs on `onLongPress`.
  Without a pointer: the keyboard's Menu key and Shift+F10 on the focused view (the web, Linux, `key_focus.rs`, Windows,
  `keyboard.rs`, where a focused text field without a listener shows its edit menu, Android, `KeyDispatch.java`, where
  a key no view takes stays Android's, and the headless driver's `keyboard.press("shift+f10")` there) and a screen reader's "show menu" action (macOS `AXShowMenu` on a view that
  listens, VoiceOver's VO-Shift-M; Windows UI Automation's `ShowContextMenu`) raise it too, walking out from that
  view as a click does.
  The payload's `pointerType` (`PointerType`: `"mouse"`, `"pen"`, `"touch"`, the DOM's) is `null` then, and the
  positions are the view's bottom-start corner (`nsh_core::input::context_menu_anchor`, by the surface's direction),
  so a menu opened below it starts where the view does; `ContextMenu` puts the keyboard focus on its first enabled
  item then.
- **Keyboard focus**: on macOS, the web, Linux and Android, Tab (the keyboard focus) moves between stops, in tree
  order; a click presses without focusing, so a stop's `FOCUSED` state (`focus:` classes, `.focus(..)`) is
  keyboard focus; it shows (`FOCUS_VISIBLE`: `focus-visible:`, `focusVisibleStyle`, `.focus_visible(..)`) when
  the keyboard moved it there, or the app moved it after a key rather than a press (`docs/dev/styles.md`); a
  part projected focused (a tree's or a list's cursor) shows it too while the control's focus shows.
  On iOS a tap on a stop makes it the first responder, so a hardware keyboard's keys reach it, except while the
  software keyboard is up for an input: the input keeps it, as it does when a UIKit control is tapped, so the
  keyboard stays and the layout does not move under the finger (`Mounter::press_changed`).
  Focus and presses are separate: `ViewProps::focus_stop` decides, from
  `focusable` (`Prop::Focusable`, `ViewProps::focusable`; Rust `.focusable(..)`) and whether the view takes presses,
  and every platform that moves the focus between views asks it (macOS `input::is_key_stop`, the web's
  `updateFocusable`, the headless driver's `Screen::tab_stops`). Unset, the views that take presses are stops.
  `focusable={true}` makes any view one, whether or not it takes presses: a component that takes keys while focused (a
  chart, a slider, a list that moves its selection) sets it on a view that takes no presses, so a pressable around it
  (a card that opens a page) keeps its presses; it must not listen to `onPress` just to be focusable, which would
  swallow them. `focusable={false}` keeps a pressable out: a backdrop that closes a popover, rows a list moves between
  with the arrow keys. A disabled view is never a stop; inputs that edit always are. A
  focused input that is disabled, itself or by a view around it, is blurred by the core (`Core::blur_disabled_input`):
  UIKit, Android and AppKit leave its field editing. A stop hears `onFocus` /
  `onBlur` (`EventKind::Focus` / `Blur`, as inputs do) when the keyboard focus reaches and leaves it: AppKit's first
  responder, the browser's `:focus-visible`; the headless driver's Tab moves it the same way there. Any view hears `onFocusIn` / `onFocusOut` (`EventKind::FocusIn` / `FocusOut`, raised by the core as the view enters and leaves `focus-within`; Rust's `ElementRef::on_focus_in` / `on_focus_out`) when the focus comes into it from outside and leaves it, not as it moves between the views inside: a panel notes where its focus was and puts it back later with `ref.focus()`. Return and Space
  press the focused stop only when it takes presses; a stop that takes none hears its keys through the keymap (`on_key`
  / `on_key_with`, bound while it is focused, as `DataTable`'s controller does), Return and Space included. On a stop
  that takes presses, plain Return and Space fire only the focus' own bindings (`KeyOptions::for_focus`, TS's `forFocus`: a
  component's keys while its part has the focus or its popup is open, a menu button's Return opening its menu), else they press
  it; an app's other bindings of those keys (a dialog's Return for its main action) give way to the control the user
  moved the focus to, on every platform (`Keymap::find_at`, `input::presses_focused_control`). A binding that takes
  them over a pointer's focus (`KeyOptions::over_focused`'s `OverFocused::Pointer`, TS's `overFocused: "pointer"`: a media player's Space)
  fires instead, before the focus' own, when it is eligible in the current window and a pointer gave the focus: the core notes it as the focus is reported
  (the input modality then, or a popup a press opened giving it back, `Core::pointer_focus_back`) and mounts the
  keymap again as it changes, carrying it (`Keymap::pointer_focus`), only while a binding asks; the platforms ask
  `Keymap::find_with` or, matching the bindings themselves (GTK), `Keymap::gives_way`. Return and Space press
  only a focused stop inside the newest modal, and a focus the newest modal covers (one the app left under a dialog) has
  no keys of its own: its bindings for the focus give way to the others, the dialog's (`KeyFocus::covered`,
  `Keymap::find_with`; the headless driver, macOS and GPUI, where `focus()` can leave it there). A page a newer one
  covers, or a back pops, gives the focus back to the window (the view hears `onBlur`); the headless driver does the
  same.
  A stop the keyboard or `focus()` reaches scrolls into view in the scroll views around it, as a focused field does
  (macOS `scroll::reveal` unless a click focused it, Linux on any focus widget, the browser's own `focus()`, the
  headless driver's Tab at once); a list keeps the rows beside the focused one rendered, so Tab walks all its rows
  ("Kept rows" in `scrolling-and-lists.md`). A focus the pointer gives (`ElementRef::focus_in_place`,
  `Command::FocusInPlace`: a menu item the pointer moves onto) leaves the scroll views where they are, as a click's
  does: the view is where the pointer is, and scrolling it would put another one under a still pointer.
  (`focusable={true}` on a view that takes no presses made nothing focusable before 2026-10-26; with no release
  recorded, it now means what React Native's `focusable` and the web's `tabIndex={0}` mean.) Windows and GPUI
  move the focus between fields and native components only so far; iOS moves it between inputs; Android moves it
  between inputs and the views `focusable` or presses make stops (`Mounter.updateFocusable`, `TabOrder` in
  `nsh-platform-android`), and at its first and last stop Tab and Shift+Tab go to the embedding Android host
  instead of wrapping. Android's Tab walks the native view tree (a portaled overlay is reached where it is
  inserted, not by `ViewProps::tab_after`). While no view of the app has the focus, the window's own root holds it
  (`NshView`, or a dialog's container): at launch, and from the first key after a tap. A tap clears a focus that is
  not focusable in touch mode and leaves the window without one; the root's touch-mode listener takes the focus
  again as the next key leaves touch mode (`pitfalls.md`). Android's directional search from the root takes only
  views past its edge, and a standalone app's `NshView` and a dialog's container fill their window, so it finds
  nothing. An arrow key with no modifier that nothing in the app took (no shortcut; a `captureKeys` rule takes a key
  only where a view hears it, and while nothing has the focus none does, #2362) and that Android has nowhere else to
  take then moves the focus into the app (`ArrowEntry`, `KeyDispatch.elsewhere`): an embedded `NshView`'s host
  keeps an arrow when Android's search from `NshView` (`focusSearch`) finds a host view in its direction or a host
  scroll view around it scrolls that way. The focus goes to the first stop on screen, whatever the arrow's
  direction, or the first stop when none is on screen (`Mounter.enterFocus`), leaving touch mode as Tab does; the
  app hears that stop's `onFocus`. The press is consumed, and its release too, unless the arrow is held until it
  repeats: the repeats then move the focus Android's way and the release is Android's. Starting on screen keeps a
  scrolled page where it is, near what Android's own default focus picks (`ViewRootImpl`'s `restoreDefaultFocus`:
  the first focusable in tree order, in a scroll view the first one below its scrolled top that is on screen); from
  there Android's directional navigation moves the focus. Enter and the D-pad centre keep Android's default.
  Android's scroll views scroll with the keyboard only while the focus is inside them, so a key that neither the app
  nor Android took scrolls the page last (`KeyDispatch.scroll`, `ScrollKeys`), by the desktops' steps: an arrow (40
  points) and Space (0.875 of a page) while nothing has the focus, Page Up / Down, Home and End also from a focused
  control. An input and a hosted native view keep them. It moves the innermost scroll view in the middle of the
  window (no mouse says which) that can go that way, in a dialog without one there the one that shows the most.
  A shown overlay's content is in the Tab order where the app put the overlay, not where its native view is (at the
  end of its root view), as WAI-ARIA's non-modal popups have it: a popover's content right after its trigger, so
  Shift+Tab from it goes back to the trigger and Tab past its last stop goes on to what follows the popover. A list
  of options or a menu (a select's list, a `Menu`) keeps its place: those move the focus with their own keys. Tab
  or Shift+Tab in an open `Menu` closes every level and, in the same press, moves the focus to the stop after its
  trigger (before it, on Shift+Tab), however the menu opened: the key stops at the menu, whose popup is a window of
  its own on the desktops, and the core focuses the trigger's neighbour in its own tree order
  (`ElementRef::focus_past`: the window's or the dialog's stops, wrapping around at the ends). The core
  sets `ViewProps::tab_after` on each shown overlay (the view it follows), and the platforms that order Tab
  themselves walk with `nsh_core::input::tab_order`: the headless driver, Windows and GPUI; the TUI orders Tab by
  `MountItem::TreeOrder`, which has overlays there already. The web gets it as `tabAfter` and places the overlay
  in the same walk over the DOM, where an overlay's view is the last of its root view; the browser moves the focus
  where that order and the DOM's agree, the runtime elsewhere (`overlayTab`). On macOS and Linux the toolkit orders
  Tab (AppKit's key view loop and GTK's focus chain by position on screen). Dialogs keep the focus inside them (the
  newest modal is the focus scope) whatever this order.
  A link in text (a nested `<Text>` that takes presses, `AttributedText::links`) is a stop of its own: the core marks
  each `TextLink` with `focus_stop` (the span's `ViewProps::focus_stop(true)`: unless `focusable={false}` or
  disabled), Tab reaches it after its text view, in text order (nested links inside the one around them), the
  platform reports the span's node `FOCUSED` (`set_states`, so `focus:` and `focus-within` follow) and `Focus` /
  `Blur`, and Return presses it (`PressDown` / `PressUp` / `Press` to the span, as a click on its characters). The
  headless driver walks links (`Screen::tab_stops`), the TUI, the web (`linkStops`, the browser's ring on the link's
  elements) and Android too (`Mounter.moveFocus`: the text has Android's focus and `TextBox.focusedLink` is the link,
  drawn in the highlight color as Android's own texts draw theirs); macOS, Windows, Linux and GPUI follow in a later
  change, drawing their focus cue over the link's rects.
  A ref's `focus()` on a stop moves the keyboard focus to it as Tab does (`focus:`, `onFocus`; a popup gives it back to
  its trigger), and `blur()` takes it off: `Command::Focus` / `Blur` reach the platforms for any view, and AppKit makes
  the view first responder (`input::focus_control`, past a field that edits), the browser focuses the element with
  `focusVisible` and treats it as keyboard focus whatever its heuristics say after a click (`focusPressable`), the
  headless driver moves its focus (`focus_calls`); on a view that is not a stop it does nothing. A `blur()` takes the
  focus off its own view only: on a view without the focus it leaves an input editing elsewhere alone; only the
  root's (`dismiss_keyboard`) ends any editing. Linux grabs the
  stop's widget (`key_focus::focus`), Android requests the native focus on a managed stop
  (`Mounter.focusManaged`, focusable in touch mode for that session), and keeps a request for a view not shown yet (a
  page in the batch that pushes it or under its transition shader, a dialog's content before its window shows) until
  it is, giving it up if the view is still not shown 3 s later: the latest request wins; a `blur()` of it, of a view
  holding it, or `Keyboard.dismiss()`, any focus taken meanwhile (in hosted native content or the embedding app's
  views too) or the view's removal end it; a request dropped without effect logs a warning (`PendingFocus`; an input
  waits for its field on its own, `InputBox.focus`, and reports the wait, so the same rules end it). iOS makes the
  stop the first responder, a transparent one too (`keyboard::shown`: a popup coming in from `opacity: 0` focuses the
  item it asked for as it opens), and asks UIKit's focus engine to follow (`keyboard::request_focus`), which it does
  for a visible stop: Tab and the engine pass over a transparent one (`keyboard::visible`). Windows and GPUI leave
  `focus()` on views to them.
- **`onPanEnd` / `onPanStart`** carry `value` (`{ x?, y? }`, the axes `pan` binds): the bound pan values at that moment (a drag may grab a value mid
  animation), for snapping.
- **Imperative calls**: nodes have `focus()`, `blur()` (inputs, and views that take presses where they are stops of
  the keyboard focus: "Keyboard focus" above) and `scrollTo({ x, y, animated })` (use `ref`); lists also
  `scrollToIndex({ index, viewPosition, viewOffset, animated })`, `scrollToEnd()`, `scrollToOffset()`; every node
  `reveal({ vertical, horizontal, animated })`; `Keyboard.dismiss()` (`nsh`).
  Commands run after the commit's other mount items; list scrolls and `reveal` are resolved by the core with
  the current layout (`docs/dev/scrolling-and-lists.md`).
- **`measure()`** (on any node's ref) resolves, once the turn's changes are laid out, to `{ bounds, pagePosition }`
  or `null` (not in the tree, never shown). `bounds` is the frame in the parent, as
  `onLayout` reports it; `pagePosition` the top left corner in the root view the node is in: the surface, or the modal
  it is shown in (screens fill their stack, so a screen's views are in the surface's coordinates). Those are the
  coordinates of touches' `pageX` / `pageY`, so `e.pageX - m.pagePosition.x` is a touch's position in the measured view whatever
  view the finger went down on (`locationX` is relative to that one). The core answers it from its layout
  (`Command::Measure`, `Core::measure`: the frames it mounted, summed up the tree), never by asking the platform: the
  scroll views and lists around subtract the content offset shown with the batch (`Core::content_offset`). That is the
  platform's latest report; for a list, or the scroll view around a `viewport="parent"` list, it also counts the instant
  scrolls the core sends or queues with the batch — keeping rows in place as rows above them measure, following the end
  through a resize, or scrolling that surrounding view — while an animated scroll counts as the platform reports its
  progress, not at its destination before it gets there. Both apply their zoom scales;
  transforms, native animations included, are not applied, nor is the mirroring of
  right-to-left horizontal lists (scaleX −1). The answer settles the promise from the core's events
  (`JsEvent::Reply`), like a module call's (`nsh-js` `components.rs`). There is no `measureInWindow`: the root view is the window for a full-screen surface, and
  an embedding app knows where it put the surface.
- **Touch** (React Native semantics): the `pointerEvents` style key (`none` inherited as CSS's, `box-none` / `box-only`
  React Native's, for the view alone), `hitSlop`, `delayLongPress`, `android={{ ripple }}`
  (`{ color, borderless, radius, foreground }`, Android only); press-in waits ~130ms inside scroll views; only the innermost
  pressable view responds. Children placed outside their parent (`position: "absolute"`, `overflow` visible: a
  dropdown under its field) can be touched where they are drawn: UIKit and Android only look for a touch's target
  inside a view's bounds, so the core mounts, for each view whose descendants reach outside it, the area they cover
  (`MountItem::Overflow`, in the view's coordinates, from the layout frames and the descendants' `hitSlop`, only
  when it changes; clipping views, scroll views, lists and stacks have none). When a view is made after layout
  (a paced list row, culled content or a command for it) or reclaimed, the same batch updates the hit areas of its
  ancestors, as it does when hit slop changes without layout (`Core::flush_overflow`). A child's slop reaching out of its parent
  so takes touches through every view around it that does not clip; siblings keep their order (the topmost first). `NshView`'s `hitTest` looks in its subviews when the point is outside its
  bounds (and hit slop) but in that area, and never returns the view itself there; Android's `Box` delivers the touch
  (and the rest of the gesture) to the child whose area holds it, which passes it on to its children only, and the touch
  tracker's hit test (`TouchTracker.deepest`) descends the same way. `pointerEvents` keeps its meaning (`box-only` and
  `none` views are not entered). Views whose children stay inside pay nothing; transforms that move a child out are
  not covered. What must show above everything whatever clips it (a popover, a menu) is an `<Overlay>` (below). Nested `<Text>` spans with press handlers
  are links: the core lists them in `AttributedText::links` (UTF-16 ranges) and the block's press recognizer routes a press to
  the span under the finger (CoreText `CTLineGetStringIndexForPosition` / `Layout.getOffsetForHorizontal`). The web
  wraps a link's characters in a span inside their run (`link_parts`, `nsh.js` `fillRun`), which keeps the run's shaping
  and bidi order, and a press on it goes to the link (`linkPress`), its position in the text, as elsewhere.
- **Raw touches and the responder system**: `onTouchStart/Move/End/Cancel` (+ `Capture`), `onStartShouldSetResponder`,
  `onMoveShouldSetResponder` (+ `Capture`), `onResponderGrant/Reject/Start/Move/End/Release/Terminate/TerminationRequest`, and
  `PanResponder.create` on top. A node with any of them listens to `onTouch` natively; one tracker per root view (surface,
  modals: `touch.rs`, `TouchTracker.java`) observes without recognizing and reports touches whose target or an ancestor
  listens, with the path of listening nodes (`EventPayload::Touch`, sent to the root; moves are merged per engine turn).
  Each touch carries `pointerType`, `pressure` and `tiltX` / `tiltY` as the DOM's `PointerEvent` (`TouchPoint`): iOS
  reads `UITouch` force and the Pencil's angles, Android `MotionEvent` pressure, tool type and tilt, Windows
  `GetPointerPenInfo` / `GetPointerTouchInfo`, macOS and GTK a tablet's pen events, and the web `PointerEvent`. A device
  without pressure reports 0.5 while down and 0 once lifted. A pen also carries `eraser` and `barrel`, and a moved
  point carries `coalesced`: the samples merged into it, oldest first, without its own (the DOM's
  `getCoalescedEvents()`): iOS `coalescedTouchesForTouch`, Android `MotionEvent` history, Windows
  `GetPointerPenInfoHistory`, the web `getCoalescedEvents()`; `TouchEvent::merge_move` adds the positions of the moves
  it folds, so no platform loses them to the per-turn merge. On web, `browser/events.rs` sends these fields in each point
  from Wasm. `web/browser/gesture.js`, bundled into the realm's `bootstrap.js`, copies them to the event and the points
  in `touches` and `changedTouches`. The negotiation asks the app's handlers as in React Native (`nsh-js` `touch.rs`
  on native targets, `gesture.js` on web). A grant returning true
  (PanResponder's default) sends `SetJsResponder`: scroll
  views around stop taking the touches (UIKit: their pan recognizer is disabled; Android: `ScrollBox.jsBlocked`), so do
  the pans of the views around it (`pan` values, `onPan*`: UIKit disables their pan recognizer; Android `Box.blockPan`,
  until the finger lifts; web `blockPans`; one that started first ends cancelled), and the
  presses of the views around it end with no long press or press after them (UIKit: their `PressRecognizer`s are
  cancelled; Android: `Box.cancelPress`, `Pressable.cancel`); a native scroll view that starts dragging first cancels the
  JS touches. The `…ShouldSetResponder` handlers also get a
  `gestureState` (`ResponderGestureState`: `dx`, `dy`, `vx`, `vy`, `moveX`, `moveY`, `x0`, `y0`, `numberActiveTouches`,
  since the first finger went down; `nsh_core::element::PanGesture`, the same the core gives Rust claims). Rust components'
  nodes on the path hear the same event first and negotiate their own responder in the core (`claim_touches`,
  `docs/dev/components.md`); the core sends both sides' blocks.
- **Pans that coexist with scroll views** (`panActivation={{ activeOffsetX, activeOffsetY, failOffsetX, failOffsetY }}`,
  react-native-gesture-handler's offsets; Rust: `TouchClaim::on_pan(PanActivation)`): a JS decision to claim a touch
  comes a turn late, when the scroll view may have taken it, and claiming on start blocks the scroll view from the
  first pixel. So the platform decides, on the main thread, from the mounted offsets (`ViewProps::pan_activation`,
  `PanActivation::decide`: a fail offset passed first fails, an active offset passed activates; no active offsets: 10
  points in any direction). `PanActivation::decide_move` judges each move along the line from the previous one, so the
  offset passed first decides even when one move (several points apart) passes both; `nsh_core::input::Gate::step` and
  the iOS gate use it. A gate needs something to follow its activation, the view's native pan or its responder
  (`nsh_core::input::gate_activation`): a view whose pan is off (`pan_enabled(false)`, no `pan` values or pan
  listeners) and that has no responder decides nothing, so its content and the views around it keep the drags, as a
  stack's swipe back inside a drawer does. iOS: a `PanGate` recognizer on the view (`touch.rs`); the pans of the scroll views around
  it must wait for it to fail (`shouldBeRequiredToFailByGestureRecognizer:`), so a vertical drag scrolls once it passes
  `failOffsetY` and a horizontal one never scrolls. The scroll views inside it that cannot scroll along its one axis
  (`PanActivation::axis`; content and `alwaysBounce…`, except non-edge horizontal `PanGate`/`ActivatedPan` pans,
  which ignore `alwaysBounceHorizontal` and hold back inner scroll views that are disabled, do not overflow, or
  are at an edge in an accepted direction—yielding early past `PanActivation::MIN_DISTANCE` or at activation when
  the drag moves toward remaining scroll room, and failing at touchdown on a text `SelectionHandle`) wait too: UIScrollView's pan begins after its slop along the
  finger's path, so it would take a 1.5:1 diagonal before the gate saw 10 points sideways. Android: the root's
  `TouchTracker` decides on each move before the views below see it and, on activation, blocks the `ScrollBox`es
  around (`gateBlocked`) and disallows their
  interception; a scroll view that intercepts first (past its touch slop) wins as before. The gated `Box` takes the
  touches that go down on it, so a scroll view it lies over (a sibling under it) never gets them, and hands a tap
  (no activation, within the touch slop) to the nearest pressable `Box` around it. Web: `nsh.js` defers its
  drag scrolling while the gate is undecided. The activation travels with the touches (`TouchEvent::activated`; the
  iOS gate hands it to the root's tracker, which reports it with these touches or the next), and the gated view
  becomes the responder (its termination request is honored as for any claim). Its own `…ShouldSetResponder`
  handlers (and a Rust element's other claims) are never asked: the view is a responder exactly when its pan is
  active, so `PanResponder`'s `panHandlers` work unchanged next to the prop.
  A `direction` keeps the activation to one way and an `edge` to fingers that go down at that edge of the screen
  (the window on desktops, the page on the web; `PanActivation::starts_at`), and the view's own native pan (`pan`
  values, `onPanStart`) starts when its activation activates (Rust: `.pan_activation(..)`), so a drawer's edge pan
  and its one-way content pan need no hot zone of their own. iOS uses the system's screen edge recognizer and lets
  a navigation stack's swipe back go first; Android leaves the edges the system's back gesture takes to it.
  The exception is the thumb of a horizontal `Slider` (an enabled `Adjustable` with a horizontal orientation), which
  keeps the gesture off itself as a `SeekBar`'s does (`Box.java` `keepsEdgeSwipe`): the system decides as the finger
  goes down, before a responder is granted. `tests/slider-back-gesture/run.py` checks it under gesture navigation.
  `PanEvent::origin` is where the drag's finger went down, in the surface.
- **Accessibility**: `accessible`, `role`, `accessibilityLabel` / `Hint` / `Description` / `State` / `Value` / `Actions` / `Level` +
  `onAccessibilityAction`, `accessibilityElementsHidden`, `importantForAccessibility`, `accessibilityLiveRegion`, `testID`
  (Android: resource id). `accessibilityDescription` (ARIA's `aria-description`, `gpui-base`'s `aria_description`;
  Rust `.accessibility_description(..)`) is read after the name: a dialog's message. Windows has a property of its own
  for it (UIA `FullDescription`); the other platforms have one place for what is read after the name (AppKit's help,
  UIKit's hint, AT-SPI's and AccessKit's description, Android's hint text, the web's `aria-description`), which gets
  the description and then the hint (`Accessibility::help_text`). Roles and states follow ARIA where `gpui-base` (AccessKit) has them: `group`, `region`,
  `navigation`, `tree` / `treeitem`, `menuitemcheckbox` / `menuitemradio`, `dialog` / `alertdialog` (`nsh-base`'s
  `Dialog` is a `dialog` unless the app gives it another role, named by its label; the platforms map it to their own
  dialog roles, and on iOS to a semantic group so a labelled dialog never hides its content), `tabpanel` (the content
  a tab list's selected tab shows, which the tabs name with `accessibilityControls`: a `DockArea` group's content
  frame; GTK's tab panel role, which GTK gives AT-SPI as a panel, AccessKit's, macOS's `AXGroup` with WebKit's
  `AXTabPanel` subrole, a UIA pane read as "tab panel", a semantic group on iOS, the role description "tab panel" on
  Android); `accessibilityState.pressed` (`aria-pressed`:
  a button that has one is a toggle button) and `current` (`aria-current`: `true`, `page`, `step`, `location`, `date`,
  `time`), `hasPopup` (`aria-haspopup`: the element opens a popup, a menu or a list, and its `expanded` says whether
  it is open; `nsh-base`'s `Popover`, `Menu`, `HoverCard`, `Select`, `Combobox` and `DatePicker` set it on their
  triggers; an `expanded` element without it is a disclosure that shows its content in place; the web sets
  `aria-haspopup`, the terminal marks a disclosure `▸` / `▾` and a popup trigger not; elsewhere it is not exposed yet),
  `invalid` (`aria-invalid`: the content does not pass the app's checks, a rejected field; `aria-invalid:` classes
  style it; a slot's element keeps the app's beside the component's states);
  `accessibilityLevel` (`aria-level`: a heading's level, a tree item's depth). Per platform: macOS a toggle is
  `AXCheckBox` / `AXToggle` with its pressed value, `region` / `navigation` are `AXGroup` with WebKit's landmark
  subroles, a tree is a list of static-text items (as options: AppKit's outline rows need its rows and columns) with
  their disclosure level, `current` and a heading's level are not exposed (AppKit has no attribute for the first, and a
  heading's value is its text, which VoiceOver reads), `invalid` is WebKit's `AXInvalid` attribute, which the view
  answers itself (`view.rs`); iOS a pressed toggle carries the selected trait (UIKit's toggle
  trait is iOS 17's), mixed, `current` and `invalid` are spoken in the value (an input's `invalid` in the hint, its value
  being its text: with VoiceOver's hints turned off it is not spoken), `group` / `region` / `navigation` / `tree` /
  `toolbar` are semantic-group containers named by their label (never one element hiding their content), and so are
  `alert` / `status` / `table` / `grid` unless they hold no element, when a labelled one is an element itself
  (`native_view.rs` `is_element`), no level; Android a toggle
  is a checkable `ToggleButton`, `current` and mixed go in the state description, `invalid` there too and in
  `setContentInvalid`, roles without a widget class in the
  role description, no level, an input's on its `EditText` with its name in the hint text; Windows a toggle has the Toggle pattern (and "toggle button"), landmarks
  (`UIA_LandmarkTypePropertyId`), `Tree` / `TreeItem` control types, a heading's `HeadingLevel1`…`9`, a tree item's
  `UIA_LevelPropertyId`, `current` and `invalid` in `AriaProperties`, `invalid` also as `IsDataValidForForm` false;
  Linux GTK's roles, `Pressed` on buttons, `Level`, `Invalid` (AT-SPI's invalid entry); GPUI AccessKit's roles,
  `toggled`, `level`, `aria_current`, `invalid`; the web the ARIA attributes (`aria-invalid` on an input's field
  too; `selected` on a button as `aria-pressed`, ARIA having no `aria-selected` there: `false` once it has been
  selected, an explicit `pressed` wins, and one with `current`, `has_popup` or `expanded` gets none).
  `accessibilityActiveDescendant` and `accessibilityControls` (`aria-activedescendant`, `aria-controls`) name
  another element by its ref: the item active inside a focused control, the element it controls. The core looks the
  refs up each round into the native ids of `Accessibility::active_descendant` / `controls` (`core/relations.rs`),
  so what is named may render later or go away; the web sets the ARIA attributes on the focused element (an input's
  field), macOS answers them as `AXSelectedChildren` / `AXLinkedUIElements` and tells VoiceOver when the active item
  changes (an input that is a combo box is its field's `AXComboBox`), and Windows UIA reports the valid active
  descendant as the focused element (`GetFocus`, `HasKeyboardFocus`, and `UIA_AutomationFocusChangedEventId`) while
  keyboard focus stays on the owning control. `Environment::reads_active_descendants` says
  the platform reads them; elsewhere `nsh-base`'s `Select`, `Combobox` and `Command` announce the highlighted item
  themselves. `accessibilityControls` also accepts an ordered array of refs (`AccessibilityProp::Controls` holds a
  `Vec<ElementTarget>`, resolved into `Accessibility::controls: Vec<NodeId>` in declaration order without duplicates).
  The Web encoder retains the scalar form for one id and uses an array for multiple ids. AppKit returns linked UI
  elements, UIA returns ControllerFor providers and GTK sets the `CONTROLS` relation in `access::end_batch` once the
  batch's widgets and input editors exist. UIKit and Android have no mapping in NSH.
  `accessibilityDescribedBy` (`aria-describedby`) names the element whose text describes this one (a
  field's error line), looked up the same way into `Accessibility::described_by`; while that element is there, its
  text (its labels and texts, the hidden ones left out) is also `Accessibility::description`, in the place of the
  element's own `accessibilityDescription`, so every platform reads it where it reads a description; the web also
  sets `aria-describedby` on the focused element. Views without a label read their texts. An element with a `tooltip`
  and no name of its own (no `accessibilityLabel`, no labels or texts inside it: an icon-only button) takes the
  tooltip's text as its `Accessibility::label` while the tooltip is plain text (texts in views only), as the web's
  `title` does; the element's own label is kept apart and wins (`core/relations.rs`). The props go as one `MountItem::ViewProps`, except
  a label changing alone on mounted props (one that follows app state: a count, a price), which goes as
  `MountItem::AccessibilityLabel`. Android tells services of a drawn text's change itself (`TextBox.reportText`, as
  `TextView.setText` does): TalkBack speaks a live region from that event alone. It tells TalkBack when new props
  change what a mounted view's node says,
  as its own widgets do (`A11y.changed`, the choice in `A11yChanges`): a new state description (mixed, expanded,
  current, a value's text, invalid, with them the checked word) is a content change of that type, sent on every API
  level (before 30 the description is the node's extras entry androidx reads); a checked or pressed change or a
  gained selection of the view TalkBack just clicked (double tap), with the focus on it or an ancestor, is a click,
  from which TalkBack reads the node's new state; a change of the focused view's numeric range is a state
  description change on API 30+ and a selection before (at most one every 200 ms); anything else is a content
  change that only refreshes the node (a change the app makes by itself to a plain checked or selected state, and a
  tab selected without the focus, are silent, as there is nothing TalkBack reads for them). A first mount, an
  unchanged update, a hidden element and a view not shown send nothing; a list cell recycled for another row may
  send one, as its props change. The state words iOS and Android supply (checked, expanded, current, invalid...)
  are in the language of the app's text, as NSH's menus on the desktops are (`i18n::text_locale`): the core sends
  `Command::TextLocale` on the root of those surfaces when it changes, and the words of mounted views follow it the
  next time a screen reader reads them.
  The `increment` / `decrement` actions make an element adjustable whatever its
  role: iOS adds the adjustable trait to the traits of its role (`native_view.rs` `traits`), so VoiceOver's swipe up /
  down performs them (an `image`, `Plot`'s role, stays an image), Android offers scroll forward / backward, Windows
  makes its range value writable.
- **Frames**: `requestAnimationFrame` / `cancelAnimationFrame` follow the display (CADisplayLink / Choreographer).
- **Back button** (`nsh/mobile`): `BackHandler.on("press", listener)` (returns the function that removes it; a
  listener added while a component renders goes with it, as `keymap.bind`'s bindings do), after modals, the top
  overlay listening to `onCancel` and stacks; the app exits when nothing handles it. Rust components listen with `cx.on_back_press(..)`, before JS's listeners; the root wants
  the button while either side listens (`docs/dev/components.md`). `BackHandler.on("progress", listener)` /
  `on_back_progress(..)` follow the predictive back gesture (the root's `BackProgress`, Android 14+): while one
  listens, a gesture no modal takes goes to the app and the stacks do not preview their pop; the core decides at the
  gesture's start whether the app follows it (not when an overlay takes the press), so a gesture's steps reach the
  app whole or not at all (`element/back.rs`).
- **Keyboard shortcuts** (`nsh`'s `keymap`): the root's `Prop::Keymap` mounts the surface's whole table
  (`MountItem::Keymap`); the platform matches a key against it on the spot, consumes it and reports the root's
  `KeyCommand` (the binding's id), so the main thread never waits for JS (`docs/dev/js-modules.md`, the macOS and
  Linux pages' "Keyboard"). A binding that passes its key through (`passThrough`, Rust's
  `KeyOptions::pass_through`; `KeyMatch::Notify`) is reported and the key goes on as if nothing were bound: Tab
  still moves the focus, which is how `Select` and `Combobox` close an open list on Tab. iOS and Android match a hardware keyboard's keys: iOS in `pressesBegan:` of a focused
  focusable view (before its raw keys), of its text inputs (before UIKit's text system) and of the root view
  (presses nothing inside handled), keys named by their HID usage (`Key::from_hid_usage`) and the character they
  type, a `repeat` binding firing on a timer of its own while the key is held (UIKit sends a held key's press once);
  a Tab the table binds, or a mounted capture takes, becomes a prioritized `UIKeyCommand` so UIKit's focus traversal
  does not take it first (Command+Tab stays the system's), and a multiline input registers Tab and Shift+Tab the
  same way so they move the focus instead of typing a tab (Option+Tab types one, as on macOS); Android in `NshView.dispatchKeyEvent` and a modal's
  container (one `KeyDispatch` per window, before the focused view, after the input method) through `Native.keyDown`
  / `keyUp` / `keyShortcut`, with the table kept in Rust (`keymap.rs`) and each view's `captureKeys` rule encoded in
  its `ViewProps` for `Mounter.java` / `KeyCaptures.java`, which decides on the UI thread. Both leave a composing
  input method its keys and consume a taken key's release too. Rust views' bindings (`on_key`) join JS's in that one
  table, and the core runs their handlers (`docs/dev/components.md`).
- **Raw key notifications** (`onKeyDown` / `onKeyUp`, Rust `Interactive::on_key_down` / `on_key_up`): a platform
  sends ONE `EventPayload::Key` at the focused view. The engine's common routing takes the core's window-bounded,
  enabled path (`Core::key_path`) and notifies Rust component listeners and JS listeners once each per view, for
  both transitions; no backend sends an event per ancestor. `KeyEvent` carries the source's raw logical `key`
  (`SharedString`: the DOM's spelling for named keys, else the character the layout reports, its case kept), the
  physical `code` in the DOM's spelling (`"KeyA"`, `"ArrowLeft"`, `"NumpadEnter"`, `"ShiftLeft"`; `""` when the
  source has no genuine physical identity — GPUI's logical events, synthetic input — and never inferred from
  `key`), modifiers, repeat, `default_prevented` and `cancelled` (set on `KeyUp` when the platform cancelled the
  release, such as Android's `FLAG_CANCELED` or `onBackCancelled`). `default_prevented` is DOM-shaped observable state: the
  mounted capture rule's decision for that one transition, computed before the platform runs a default. It is not
  a veto a listener can cast: the UI thread never waits for JS or Rust callbacks, which are told afterwards, so
  GTK's propagation loop, AppKit's default handling and beep, Win32's `TranslateMessage` and `DefWindowProc`, and
  GPUI's `on_key_event` Bubble pass (it reads the window's `prevent_default` after the pass that notifies the
  listener) all run on the decision the backend already made.
  `KeyCapture` (JS `captureKeys`) stores canonical `Keystroke`s, decoded once by the shared host decoder with the
  platform's `mod`; the backend matches them against the transition's canonical shortcut stroke from its own
  matcher (`KeyCapture::captures_key`), never against `key` or `code`. A backend whose keymap
  vocabulary is richer than the physical identity (Win32's virtual key, GTK's layout groups) builds that stroke
  itself. A native adapter walks interest and capture along `ViewProps::key_parent` when it is set: an overlay's
  native view is inserted in its root view while its logical parent is the view the app put it in, and only the
  logical ancestry may hear the key. That forwarding only engages for a logical ancestry that has a key listener
  or capture rule: an ordinary overlay (a menu, a popover, a dialog with no raw-key interest above it) gets no
  override and keeps its upstream routing. The override is internal routing data (never an app prop), set by the
  core from what is mounted; native focus, hit testing and layout keep the platform parent. Native backends decide
  the capture before defaults and set `default_prevented` on the event they send; an in-process host (the browser)
  calls `LocalEngine::key_event`, which computes the same decision and returns it for the host's own
  `preventDefault`. iOS reports `UIKey.keyCode`'s USB HID usage as the DOM `code` and `UIKey.characters` as `key`
  (case and layout kept, the unmodified character only for a nonprinting control chord); UIKit sends a held key's
  press once, so `repeat` is false, and a Tab delivered as a prioritized `UIKeyCommand` has no `code` and no invented
  release. A focused native text input keeps the keys that edit it (nothing an ancestor captures
  intercepts its typing, caret or editing, and input methods own their composition). A legacy terminal reports
  only strokes: no invented releases, repeats or codes. Losing the window's focus clears held state and synthesizes
  nothing; a real release is reported where the focus is, as the DOM does. Android builds the event from
  `KeyEvent`: `key` is the printable character the source reports with its modifiers, else the key code's DOM name,
  else `"Unidentified"` (never the US layout's character in its place); `code` is the DOM `KeyboardEvent.code` of
  `KeyEvent.getScanCode()` (the kernel's evdev code), so a synthetic `adb shell input keyevent` has `""`, and an
  unknown code is never derived from the key code; `repeat` is `getRepeatCount() > 0`; and `default_prevented` is
  the rule `KeyCaptures.java` matched before Android's defaults. A system key (Back, Home, volume, media, camera,
  call) is never captured, not even by `all`, and is still notified; a `KeyUp` is notified at the focus that has it
  now, even when the app's shortcuts owned the press or Android cancelled the release (`FLAG_CANCELED` / `onBackCancelled`,
  which reports `cancelled: true` with `default_prevented: false`).
  The generated props are common host props, as `focusable` is: a `Scroll`, `List` or `Overlay` can listen or
  capture for a focused descendant with the same typed Rust and TSX interface as `View`.
- **System UI**: the status bar follows UIKit, where the topmost view controller's `preferredStatusBarStyle` decides
  and Info.plist holds the default: a page's or dialog's `statusBar` (`{ foreground, hidden, animated }`, a host prop
  of screens and modals, `ScreenProp::StatusBar`, decoded to a `StatusBarSetting`; `Screen::status_bar` /
  `Modal::status_bar` in Rust) is one entry of the surface's layers while the node is in the tree, over the app's
  default (`nsh.json` `"statusBar"`: the bundler checks it and the entry's `setup` sends `Command::SetStatusBar`; a
  Rust app's `Root::status_bar`). The core layers them (`docs/dev/components.md`); iOS and Android apply the merged
  `Command::StatusBar`, the desktops and the web ignore it. `AlertDialog.show({ title, description, actions, presentation })`
  (`nsh/base`: a promise of `{ action }`, the chosen action's `id` (required: the app's name for it, never its label), `null` when closed without an action;
  `presentation: "actionSheet"` is a list dialog on Android; every label is the app's: NSH adds no strings of its
  own, and an iPad / Mac action sheet gets an untitled cancel action). Answers come back as the
  root's `Dialog` event, which the core resolves. Embedding apps forward their controller's status bar to `nsh_status_bar_style()` / `_hidden()` / `_animation()`,
  and its `supportedInterfaceOrientations` to `NshAppView.supportedInterfaceOrientations` (a page's `supportedOrientations`; `nil`: the controller's own).
- **Right to left**: the user's language sets the root's direction (again at once when it changes);
  `direction` (`inherit` / `ltr` / `rtl`) overrides it per view. The core resolves each node's direction (inherited, also for
  subtrees built detached), sets taffy's `direction` (rows run from the right), keeps the left and right properties
  where they say (margins, paddings, insets, borders, corners, in classes and style keys alike, as in a browser) and
  places the logical ones (`marginStart`, `start`, `borderTopEndRadius`, `ms-*`, `start-*`, ...). A
  direction change sets the direction in place and restyles the nodes with logical properties or `rtl:` classes. Text:
  `auto`, `start` and `end` alignment follow the direction, `left` / `right` keep their side, `writingDirection` sets
  the base direction (else the content's). Native widgets mirror (`MountItem::LayoutDirection`:
  `semanticContentAttribute`, `View.setLayoutDirection`; Android apps need `android:supportsRtl`). Horizontal scroll views
  are laid out left to right and their children mirrored in the content by the core (a right-to-left row would overflow to
  negative offsets), starting at the right end and keeping their distance from it; horizontal lists are flipped natively
  (`ScrollConfig::mirrored`: the scroll view and each cell get scaleX −1, composed with their transforms), so the list's
  offset logic stays left to right.
- **Environment** (reactive accessors; `nsh` (`safeArea()`, `safeAreaInsets()`, `keyboardFrame()`)): `windowSize()`, `safeArea()`, `keyboardFrame()` (`{ height, duration }`: how
  far the keyboard reaches into the surface, the bottom safe area under it included, on every platform),
  `colorScheme()`, `fontScale()`, `localeSettings()` (`Environment::locale_settings`, `LocaleSettings`, one value and
  one signal, as the systems change these together; a `computed` of one field reruns only its readers; the
  locale's (it alone as the languages, its region's preferences) in UTC headless unless a test sets them): `languages`
  (`Languages`: the system's preferred languages, most preferred first, at most 8, never empty, an embedding app's own
  language first; the web the browser's), `timeZone` (`TimeZone`: the zone's name as the system gives it, an IANA name
  or an offset zone; the platforms write the system's, the web the browser's, read again when the page shows or gets
  the focus), and the regional preferences `hourCycle`, `shortDatePattern`, `firstDayOfWeek`, `measurementSystem`,
  `temperatureUnit` (the system's settings, else the region's, CLDR 48's (`LocaleSettings::of`; the short date
  pattern from a table of common languages, `SHORT_DATES`, else root's `y-MM-dd`; `DatePattern`, inline and `Copy`,
  `DatePattern::from_windows` reading a Windows date picture); `LocaleSettings::parse` reads a platform
  identifier's region and its `-u-` / `@` keywords (`hc`, `fw`, `ms`, `mu`, `rg`); the web the browser's hour cycle
  and first day for its language, its likely region's units; both are `#[doc(hidden)]` plumbing for the platforms, as
  are `Languages::parse` / `one`, `TimeZone::posix` and `HourCycle::of_pattern`), `lifecycle()` (`Environment::lifecycle`, `Lifecycle`: `active` / `inactive` /
  `background`, React Native's states; the platforms write it as the system reports the app's, the web from the
  page's `visibilityState` and focus, iOS from the notifications of the scene of the surface's window
  (`UIScene`'s `didActivate` / `willDeactivate` / `didEnterBackground` / `willEnterForeground`, filtered by the view's
  `window.windowScene`, its `activationState` read when the view moves to a window), UIApplication's
  (`didBecomeActive` / `willResignActive` / `didEnterBackground` / `willEnterForeground`) while it is in no window
  with a scene, by the notification: the scene and `applicationState` still say active during `willDeactivate` /
  `willResignActive`; Android from `NshView`'s activity: resumed is `active`, paused or started again
  `inactive`, stopped `background`, through one `ActivityLifecycleCallbacks` per application, registered by the first
  view attached and kept, which remembers each activity's last state: a view attached again starts from it). The change reaches JS through the engine's thread, and iOS may suspend the
  process seconds after `didEnterBackground` (Android's `onStop` is looser): `background` is for pausing work, and
  the user-facing docs say to save as changes are made. `wake_count()` / `wakeCount()` (`Environment::wake_count`) counts
  the system's wakes from sleep, which `lifecycle()` may not show (a lid closed and opened with the app in front):
  the desktop backends add one to each surface's on the system's report (macOS `NSWorkspaceDidWakeNotification`,
  Windows `WM_POWERBROADCAST` / `PBT_APMRESUMEAUTOMATIC`, Linux `logind`'s `PrepareForSleep(false)`); headless tests
  wake with `app.wake()`. `network()` (`Environment::network`, `Network`: the default route's `NetworkKind`,
  expensive, constrained, iOS's `CellularData`) is the process's route, which each surface reports in its environment:
  iOS and macOS from one shared path monitor (`nsh_platform_apple::network`, iOS adding `CTCellularData`), Android
  from one default-network callback (`NetworkState.java`), Windows from `Windows.Networking.Connectivity.NetworkInformation`
  (`nsh-platform-windows`'s `network.rs`), the web from `navigator.onLine` / `navigator.connection`;
  the other backends leave it `Unknown`, which counts as online. Headless tests change it with
  `app.setNetworkState`. `padding-bottom: env(keyboard-inset-height)` pads a view by the keyboard's height, animated with the keyboard
  natively, for content outside scroll views (message bars). Inputs inside a scroll view are kept clear of the keyboard natively (bottom inset + scroll to the
  focused input), with no JS involved. iOS measures what the keyboard covers where layout puts the input and its scroll
  view, without the layers' transforms: a sheet whose input takes the focus as it comes in is not moved up again by
  the entrance still in motion.
  Both move as one with the keyboard: `LayoutCurve::Keyboard` (`type: "keyboard"`) is the system keyboard's own curve,
  started when the keyboard started to move, however late the batch arrives. iOS takes the notification's curve (7, a
  spring UIKit has no name for) and moves the layers' new animations back to the notification's time (`beginTime`,
  `KeyboardMotion::aligned`), and runs the scroll view's inset and scroll in one animation of that curve; Android takes
  the IME's `WindowInsetsAnimation` (interpolator, duration, start; API 30+) and fast-forwards its animators to it
  (`Mounter.keyboardAligned`), the scroll to the input included.
- **Presses on inputs**: an input's field keeps its own clicks and taps (the caret, a selection, the focus, its edit
  menu), on its text or on its padding; only an `Input` that listens to presses hears them, after the focus the press
  gives the field, and no view around it does, on every platform. A drag or a touch held on the field is the field's,
  not a press. An input that listens is still read as its text field, not as a button around it, and is no stop of
  Tab of its own.
- **Controlled inputs**: each native edit carries an edit count; a `value` from JS is applied only if it is based on the latest
  edit, so a slow JS round trip can never overwrite newer typing (React Native's eventCount).
  While an input method composes, a `value` is held natively and applied when the composition ends, if no edit came
  after it: setting a field's text ends its composition on every platform, so an app that uppercases or filters its
  value would otherwise commit the pinyin as typed (#170).
  The input follows the writes to the signals its `value` reads, not only the changes of the value: once the user has
  typed, any such write gives the input its value back, however late, also when it leaves the value as it was (a letter
  a digits field rejects, a text cut to its limit). An edit that no write answers stays as typed, so an app may take it
  later or never. A write that changes nothing runs no effect, so the graph keeps the bindings the user has typed over
  (`Graph::edited`, `nsh-core/src/reactive.rs`; almost always none), and only those are looked at: by a write that
  changes nothing, and by a binding that ran and gave the same text. A signal that holds an object counts as a whole.
  In a spread, the text has an effect of its own, as when it is written as an attribute, so a write for another prop
  is not one for the text; each run of the spread makes that effect again, and an edit goes over to the new one
  (`Graph::rebound`). A function that reads the signals of all its props when it is called (`() => ({ value: code(),
  placeholder: hint() })`, spread or merged) is left out (`shared_reads`): which prop a write is for cannot be told, and
  a rejected letter that stays is better than lost text. The hosts then send `Prop::Value` again
  (`Host::take_ops` in `nsh-js` and on the web, `Core::drain_views` for Rust views), so the edit count, the
  composition and the caret are handled as for any `value`. When JS gives the text to a Rust component as a prop, the
  core tells JS that the component's input was edited (`JsEvent::Typed`, only for a component with both props and a
  listener from JS), and JS watches the component's string and number props in the same way. A component must
  therefore not write a signal its input's text reads for an edit it only reports: that write would answer the edit
  before the app does, and take the letter back (`shows_query` in `combobox.rs`).
- **Caret**: `onCaretMove` reports where the caret is, for what opens at it (an `@` mention's suggestions):
  `bounds`, a `Bounds` in the input (its border box: padding, border and the input's own scrolling applied), as wide
  as the platform draws the caret and as tall as its line, at the selection's `end` (on Windows, GPUI and Linux,
  whose editors keep a caret inside a selection, at that caret: `start` for a selection made backwards); and
  `pageBounds`, the same in the root view, which the core adds (`Core::locate_caret`: the input's `measure()`
  position plus `bounds`, as of the event) and an `Overlay` takes as its `anchor`. It is reported while the input
  has the focus, whenever the caret moves: with the selection, and with the selection unchanged when the text scrolled
  (a text area's scroll view, the desktops' wheel) or was laid out again at another size (wrapped elsewhere). A page
  that scrolls under the input does not report it: `pageBounds` is where the caret was then. It is an event of its
  own rather than more of `onSelectionChange`'s payload: that event's payload and when it fires are kept as they
  shipped (`compatibility.md`). Each platform asks its editor: UIKit `caretRectForPosition:` (the shown caret's,
  even with `caret={false}`, through the input classes' `nshCaretRectForPosition:`), converted to the input's
  container; Android the EditText's `Layout` (`getPrimaryHorizontal`, the line's top and bottom, the total padding
  and scroll; Java reports `boundsX` / `boundsY` / `boundsWidth` / `boundsHeight`, which `Native.eventMap` folds
  into `bounds`); AppKit the editing text view's `firstRectForCharacterRange:` (the field editor while a field
  edits), from the screen to the input view; GTK `gtk_text_compute_cursor_extents` and
  `gtk_text_view_get_cursor_locations`; Windows and GPUI their own editors' caret (`caret_rect`); the web a hidden
  copy of the field (its font, box and wrapping) holding the text up to the caret; `nsh test` the headless model of
  `ApproxTextEngine` (characters `0.55 ×` the font size, lines `1.2 ×`). Empty `bounds` mean the platform
  could not place it (no layout yet). Rust: `on_caret_move` with a `CaretEvent`, and
  `overlay().anchor_bounds(...)`.

- **Paste**: `onPaste` reports what the user pasted (`EventPayload::Paste`, `PasteEvent`): `text`, `html` (the clipboard's `text/html`, read on Linux, UTF-8 or UTF-16 as Firefox
  writes it, and on the web; `RichEditor` parses it into its schema), `files` (data on
  the clipboard, images: `PastedFile`s whose bytes become JS `File`s in `nsh-js` `payload_object`, never a JS string
  or base64) and `uris` (local files' `file:` URLs, as `onFileDrop`'s). A file larger than `pasteMaxSize`
  (`InputConfig::paste_max_size`) goes to `too_large` (JS `tooLarge`: name, type, size) without its bytes: the
  engine moves any the platform read into it, and platforms that know a file's size first (iOS, Android, web) never
  copy its bytes. The platform reads the clipboard in the
  paste's own handler, on the user's paste only, and only when the app listens. Whether the input inserts the text is
  answered at once from `pasteBehavior` (`InputConfig::paste_behavior`: `"insert"`, the default, or `"report"`);
  images and files are never inserted. Inserted text is clipped to what `maxLength` leaves room for, as a browser's
  `maxlength` clips it. `maxLength` counts characters (Unicode scalar values, Rust's `char`) on every platform, and a
  cut falls between user-perceived characters (`text_edit::clip_chars`): an emoji counts once and is never split. The event comes before the `onChangeText` of the text it inserts (Linux:
  maybe after, as GTK's own paste and NSH's read of the clipboard are both asynchronous; with `"report"` nothing is
  inserted, so it comes first). An app that decides per paste uses `"report"` and inserts what it allows with the
  ref's `insertText` (`Command::InsertText`): the text in place of the selection as the user's edit, `maxLength`
  and the line rules applied, `onChangeText` reporting it, no key, and a step of the platform's undo history, which a
  new value is not. Linux: the editors' `delete-from-cursor` / `insert-at-cursor` signals (`GtkText`; inserting
  from outside an edit would clear its history) or one user action on the `GtkTextBuffer`; web: `execCommand("insertText")`;
  Android: `Editable.replace` on the selection (filters such as `maxLength` apply); headless: at the end, as a paste; Windows and GPUI insert nothing yet and log a warning.
  During an input method's composition Linux and the web insert nothing and log a warning. With `"insert"` the
  input has inserted the paste already, so an `insertText` from `onPaste` inserts it a second time. Where Paste is offered, it is offered for images and files too while
  the app listens. iOS: `Field` / `Area` override `paste:` (`system::pasted`: strings, `IMAGE_TYPES` data else
  `UIImage` PNGs, file URLs, and the data of items that are no text, link or image, as a document copied in Files,
  named as its item provider suggests) and `canPerformAction:withSender:`; with a `maxLength` they insert the clipped text
  themselves (`paste_text`, the test agent's paste too) instead of UIKit's `paste:`; Android: `setOnReceiveContentListener` (API 31;
  the clipboard and keyboards' rich content; images opened from their content URIs and read by Rust into native memory, through `Native.paste`; the text
  goes back to the EditText while it inserts) and `onTextContextMenuItem` before; on every version a paste from the
  EditText's text toolbar ends that toolbar, one that inserted nothing included; macOS: `TextArea` and a field
  editor of NSH's (`FieldEditor`, from `FieldCell`'s `fieldEditorForView:`, one per window; masked fields keep
  AppKit's) override `paste:` / `pasteAsPlainText:` and `validateUserInterfaceItem:`; Windows and GPUI: their own
  editors' paste (the clipboard's PNG or bitmap, `CF_HDROP`; GPUI's `ClipboardEntry::Image` / `ExternalPaths`);
  Linux: the `paste-clipboard` signal (stopped for `"report"`); web: the field's `paste` event (`preventDefault` for
  `"report"`; `clipboardData.files`' bytes handed to `nsh_paste` with a JSON header, each file in WebAssembly memory
  of its own that the engine takes over). `nsh test`'s `app.paste(selector, { text, html, files, uris })` pastes as
  the user does (files are filesystem paths or `file:` URLs whose bytes are read): headless, and on macOS and iOS through a pasteboard of the test's own (`TestStep::Paste`), the machine's
  clipboard untouched. `onPaste` is kind 64: `EventMask` has two words.
- **Edit menu** (internal, for components that draw their own selection: `RichEditor` on touch screens):
  `ElementRef::open_edit_menu(bounds, actions)` on a focused input (`Command::OpenEditMenu`, `bounds` in the root
  view) opens the system's menu there offering `actions`, `close_edit_menu` closes it. The actions are
  `EditAction`s, named as gpui-base's input actions (`Cut`, `Copy`, `Paste`, `SelectAll`); the component leaves out
  what cannot apply rather than disabling it. iOS (`input.rs`): a `UIEditMenuInteraction` on the field
  (`UIMenuController` before iOS 16), its target rect the bounds, preferring above them; while the menu is the
  component's, `canPerformAction:` offers only what it asked for (Paste with something on the pasteboard) and `cut:` /
  `copy:` / `selectAll:` report instead of acting. Android (`InputBox.openEditMenu`): a floating `ActionMode` with
  the system's Cut, Copy, Paste and Select all. Chosen actions come back as `EventKind::EditAction` (`action`: `cut`,
  `copy`, `selectAll`); Paste is the input's own paste (`onPaste`). Other platforms ignore it. Headless, `app.menu()` lists
  it with the platform's labels and `chooseMenuItem` chooses from it (Paste pastes the test's clipboard).
- **Keyboard trackpad** (internal, for components that draw their own caret: `RichEditor`'s sink): an input that
  listens to `EventKind::FloatingCursor` (`onFloatingCursor`) gets the keyboard's trackpad instead of moving its own
  caret with it. iOS 17 and later (`input.rs`; earlier systems keep UIKit's, `reports_trackpad`): `Field` and `Area`
  override `beginFloatingCursorAtPoint:` / `updateFloatingCursorAtPoint:` / `endFloatingCursor` and report them
  (`phase`: `start`, `move`, `end`; `position`: the trackpad's point in the input, none at the end) instead of
  calling UIKit's, and while the gesture runs and the input has the focus `closestPositionToPoint:` answers its
  caret, so the keyboard's own selecting at each point moves nothing. Only the moves between points mean anything:
  the first says nothing of where the caret is. The listening is set with the events (`set_view_events`) and kept
  across a field and text view swap (`Input::configure`). Other platforms send nothing.

Text, styles, scrolling and lists, animation, canvases and images have their own pages.

## Overlays

`<Overlay>` (`nsh`; Rust `overlay()`) shows its children on top of the root view it is in: the surface, or the
dialog around it (`Modal`). It is the one mechanism popups are built on (`nsh/base`'s `Popover`, `HoverCard`, `Menu`,
`ContextMenu`, `Tooltip`, `Sheet`: `components.md`); it draws nothing and closes nothing itself.

- **Where it stays and where it shows** (`core/overlay.rs`): the node stays its parent's child for everything but its
  native view: the reactive owner and context, inherited text styles, events and its lifetime (released with the
  parent's subtree, hidden while a view around it is out of the tree, not made natively or `display: none`). Its
  native view is a plain view (`ViewKind::View`), inserted into the root view by the core, above that root view's own
  children (`native_before` puts them below the first overlay) and the overlays shown before it: one shown later is on
  top (nested overlays above the ones around them). Each commit `sync_overlays` works out which overlays are shown and
  where, and moves their views (`Insert` / `Remove`), so the platforms need nothing of their own: they draw and
  hit-test it as any view of the root, with the views' own z order.
- **Layout**: a layout root of its own, laid out in a box the size of its root view (`position: fixed`: its insets,
  size and margins are against that box; `inset-0` covers the root view), or with an anchor in the root view's safe
  area less `margin` (below), which its insets, percentage sizes and margins are against then. With `anchor` (a ref
  of a view, `{ x, y }` in the root view's coordinates, touches' `pageX` / `pageY`, or a `Bounds` there, an input's
  caret, `onCaretMove`'s `pageBounds`: `OverlayAnchor::Bounds`) the core places it on a side of the anchor's frame
  (`nsh_core::overlay::place`): `placement` (`"top"`, `"bottom"` (default), `"left"`, `"right"`), on the other
  side when only that one has room, the side with more room when neither has; `align` along it (`"start"`,
  `"center"` (default), `"end"`; start and end follow the direction above and below); `offset` from the anchor; then
  moved along the side to stay inside the root view's safe area less `margin` (for the main root view's overlays, less
  what the software keyboard covers of its bottom too, placed again as the keyboard moves; or the area the platform
  shows them in, `Core::set_overlay_area`: the web's `overlays: "viewport"`, the window; GPUI's for a surface embedded
  in part of its window, the window; for any root view,
  `Core::set_root_overlay_area`: Windows' work area of the window's display, macOS's screen less the menu bar and the
  Dock unless the window is above them, below). An anchored overlay is laid out in
  that area rather than the whole root view, so content wider than it (a paragraph) wraps within it; in a terminal,
  within that area less the frame drawn a Cell outside its box. A side placement (`"left"`, `"right"`) is laid out in
  the whole area too: the side's room is the `available` of `onPosition`, which an overlay follows to fit it. Rust's
  `anchor_beside(row, menu)` (`OverlayAnchor::Beside`, a submenu's) lines its content (inside its own padding and
  border) up with the row along its side, so a submenu's first item is level with its trigger, and places it outside
  the menu around the row across it, so `offset` is a gap from the menu's edge, not from the row inside its padding.
  Rust's `anchor_content(r)` (`OverlayAnchor::Content`, `Popover`'s, `HoverCard`'s and a desktop `Menu`'s) places it
  against what the view draws: the box around its children with its padding and border, along an axis its style leaves
  `auto` (a wrapper its parent stretches); the element that takes a component's slot goes by its own box, whether a
  TSX or a Rust app passed it (`Core::content_anchor`: the slot's holder is that wrapper). The anchor's frame is
  `Core::measure`'s (scroll offsets and zoom applied, transforms not), so the overlay follows it as it scrolls and moves:
  `place_overlays` places anchored overlays again at the end of every commit (after the lists and the scroll offsets
  the platform reported). `onPosition` reports where it went (`placement`, the frame as `bounds`, `available`:
  the room on that side, what a menu may grow to). An overlay whose max size along its side is the `available` it was
  told (a select's or a date picker's popup, held to the room and scrolling past it) chooses its side at its natural
  size, not the size that room gave it (`Core::natural_extent`, `nsh_core::overlay::place_fitted`): one that grew
  past the room below, or opens again with the last room below still set, goes above when it fits there whole; on
  the side with more room, limited to it, when it fits on neither. The core measures it without that limit only
  while the limit holds it, once per layout. A view inside an overlay measures in the root view's coordinates.
- **Covering the anchor** (`OverlayConfig::cover`, `OverlayProp::Cover`; Rust `overlay().cover(&element_ref, shown)`;
  no JS prop): instead of on a side, the overlay starts where the anchor does, with a view inside it centered on the
  anchor vertically (a select's selected row over its trigger, title on title: shadcn/ui's `item-aligned`), then moved
  to stay inside the safe area less `margin`. The view's frame in the overlay is kept while the overlay keeps its size
  and the view its place in its parent (`Core::covering`, `OverlayState::covered`), so the overlay stays put while
  its rows scroll; without the view (not rendered, nothing selected) the overlay is placed on its side as usual.
- **Dismissal is reported, never decided**: `onPressOutside` (a finger or button went down outside the overlay, its
  anchor and the overlays inside it, skipping overlays on their way out (`OverlayProp::Closing`, which `nsh-base`'s
  popups set through `PopupPresence::part`): while an open overlay listens, the shown overlays, its anchor and root
  view listen to touches, the root view gets `onPressOutside` for secondary-click dismiss, and the core reads each
  touch's path, `overlay_touches`); `onCancel` (Escape, the Android back button or
  VoiceOver's escape gesture on iOS (`RootView`'s `accessibilityPerformEscape`, as the back button), to the top
  overlay listening only, not one on its way out (`OverlayProp::Closing`, which `nsh-base`'s popups set through
  `PopupPresence::part`), for the back button and the escape gesture, not one that hears only Escape
  (`OverlayProp::EscapeOnly`, `nsh-base`'s toast stack, for which the root does not listen to back), and only
  while no dialog is shown above its root view, whose own close takes the key first (`Core::under_dialog`): the
  core binds Escape in the root's table, one binding in each window showing such an overlay, scoped to that window
  like a view's `on_key` (`KeyBinding::window`), its id derived from the window (`overlay::escape_binding`), so
  Escape goes to the top overlay of the window it is pressed in; the back button, which only the main window sends, goes to the main window's, before
  the views' and JS's listeners). Whether to close is the app's or `nsh/base`'s.
- **Shown beyond the root view**: a platform that shows a root view's anchored overlays outside it gives the core
  the area they may take, in that root view's coordinates (`Core::set_overlay_area` for the surface's root view,
  `Core::set_root_overlay_area` for any; `None` takes it back, and a window root forgets its area as it goes). The
  core places them in it and marks each so placed `ViewProps::beyond_root` (with `overlay_anchor`; never in a
  terminal grid, which projects every overlay itself): the one thing a platform goes by. Such an overlay stays where it
  is in the tree, its frame in the root view's coordinates, so focus, keys, hit testing and accessibility are its
  window's; only where it is drawn moves (the web's top layer, the desktops' popup windows: `windows.md`, `macos.md`,
  `linux.md`; GPUI's deferred layer over its window: `gpui.md`). A platform that cannot know where its window is (Wayland) gives a room instead
  (`Core::set_root_overlay_room(root, size)`): the core lays the overlays out in it, places each on its side of its
  anchor as if nothing were in the way (no flip, no slide), and the platform has the compositor place the popup against
  that anchor and says where it went (`Core::set_overlay_placed(id, origin, placement, size)`); the core takes that origin and
  side while the anchor and the overlay's size are those it was placed for, and reports them to `onPosition`. A `size`
  less than the overlay's (the compositor shrank a popup the screen had no room for) is its room beside that anchor: it
  is laid out in it and told it as `available`, so a list scrolls within what is on screen. A press beyond
  the root view reaches the core as `Core::presses_beyond_root` (every overlay watching presses) or
  `Core::presses_beyond_root_of(root, page)` (those shown in that root view only: a press on one desktop window's
  frame leaves the other windows' menus open).
- **Hints (tooltips)**: an overlay with `OverlayConfig::hint` (Rust `overlay().hint(delay)`, `OverlayProp::Hint`; no
  JS prop) is shown by the core, as GPUI's tooltips are. While it is in the view on a desktop (the environment's idiom),
  its anchor (its parent, the nearest node with a layout, when it has none) listens to `onMouseEnter` / `onMouseLeave` and
  touches (`Node::overlay_watched`'s `watch::HINT` bit, mounted with the events JS asked for, hover also while the view
  is disabled). `onMouseEnter` starts a task of the components' executor (`act_after`, `Action::Hint`) that wakes the
  engine after the delay; then the hint shows in the commit (`sync_overlays` leaves a hint the pointer has not asked
  for out of its root view). `onMouseLeave`, a touch down whose path holds the anchor, or the hint leaving the view hide
  it. Once the pointer showed a hint it moves on without waiting, so a toolbar's tools read in turn (`gpui-base`'s
  `TooltipDefaults` grace period, Radix's `skipDelayDuration`): `onMouseLeave` of an anchor whose hint the pointer
  showed, in the view, starts the grace period (`Overlays::grace_from`, on the engine's clock), and `onMouseEnter`
  within the grace period (`HINT_GRACE_PERIOD`, 300 ms, fixed), or while another hint the pointer showed is
  still in the view (an anchor inside another), shows it at once instead of starting the task (`Core::hint_skips_delay`), asking with `HintReason::Instant` so its
  owner skips its entrance too (`Tooltip` mounts in its look, without its starting look: Radix's `instant-open`).
  A touch down on an anchor or Escape ends the period (acting on the anchor, as `gpui-component`'s press hides its
  tooltip with none); hints the focus or the owner showed start none. A hint whose delay never ends (`HINT_ENDLESS`,
  `Tooltip`'s `delay` of `Infinity`) takes no part and still waits. In every idiom the focus the keyboard moved shows it too (WAI-ARIA's tooltip
  pattern): `Core::focus_hints`,
  after `update_focus_within`, shows the hint of the nearest anchor on the focus chain (up to the overlay the focus is
  in, so a popup's focus is not on its trigger's hint) at once when the keyboard brought the focus there, and hides it
  when the focus leaves. Which input moved the focus is decided as it is reported (`classes::focus_reported`:
  `Core::focus_by_keyboard`, by `keyboard_moves_focus`: `focus-visible:`'s rule, `styles.md`, without its exception
  for an input that edits), so Tab, a group's arrows, a shortcut and the app's `focus()` after a key show the hint, and
  a press, a tap or a click that focuses the anchor (a click on a stop where the platform focuses it, a tap into a
  field, a component's or the app's `focus()` after a press) leaves the hint to the pointer, as Radix's tooltips do:
  the press hid it, and it stays hidden after the pointer left. A key typed later, the focus staying, shows
  `focus-visible:` and no hint. Closing a modal also restores focus without opening a hint,
  including after Escape; the restored focus keeps its ring. The next user action resumes normal
  hint handling, so fresh hover or keyboard navigation can show one again. The hint shows once the keyboard moves the focus to the anchor (a move inside the
  anchor decides nothing again). Before any input the focus counts as the keyboard's (an `autoFocus`), as it
  does for `focus-visible:`. A hint binds no key, as the desktops' tooltips take none: Escape does with
  one shown what it does without it. A hint a press hid shows for the focus again only once the keyboard brings the
  focus back. The overlay hears what the pointer and the focus ask for (`Show`, `Dismiss`: `on_hint_show` /
  `on_hint_hide`, with a `HintReason`: `Pointer`, `Focus`, `View`), and `OverlayConfig::open`
  (`hint_open`) decides instead when its owner does (`nsh/base`'s `Tooltip`, whose own state is controlled or not).
  Touch screens never watch the pointer: a hint shows there for the keyboard's focus (a hardware keyboard) or when
  `open` says so. The overlay should not take the pointer (`pointerEvents: "none"`).
- **A link's hint** (a hint overlay whose parent is a link of a text: a nested span, `AttributedText::links`): the
  span is its anchor (`Core::hint_anchor` takes any span, `is_text_span`, since the watch is what makes it a link;
  `is_link_span`: a span taking presses or watched for a hint). A span taking no presses (`RichEditor`'s link mark,
  whose presses are the editor's) is a link for the pointer only: `MouseEnter` / `MouseLeave`, `focus_stop` false,
  and none inside a span that takes presses (that one keeps the press); the platforms route presses, the pointer
  cursor and Tab only to links whose events take presses (`has_press`; the web's `PRESS_EVENTS`). The span has no
  frame, so
  the platforms report the pointer over its characters: while a hint watches the span (`watch::HINT`), its
  `TextLink::events` carry `MouseEnter` / `MouseLeave` (`collect_text`; `rewatch` merges the block again), and each
  desktop backend sends them to the span's node as the link under the mouse changes (`hover_link` in the macOS,
  Linux, Windows and GPUI `input.rs`, from the pick their cursor or hover already makes; the web's
  `installLinkHover` over the runs' link spans; the headless driver models links as views). The hint is placed
  against where the pointer came over the link (`OverlayState::pointer`, an `OverlayAnchor::Point`), against the
  text block for the keyboard focus; a press on the block hides it (the block listens to touches), and so does a
  scroll of a scroll view or list around the link (`Core::set_scroll_offset` → `overlay_scrolled`: the point would
  stay behind; the pointer coming over a link again shows it there). `nsh-base`'s
  `Link`, `TextView`'s links (and images in them) and `RichEditor`'s link mark show their destination with it
  (`link_hint.rs`: the link's title — Markdown's, HTML
  `<a title>`'s, the mark's `title`, `Link`'s `title` prop — over one row of
  `open_url::hint_url`'s two parts, laid out LTR (`direction`) in every app: a head of scheme, host and port that
  never shrinks or wraps and a rest that alone gives way, one line with a middle ellipsis (`EllipsizeMode::Middle`),
  IDN hosts as punycode; paths and anchors as written, escaped; `Link`'s below the link, by default apart from an app's
  `tooltip` above it, though either may flip near an edge); hint overlays inside an element count
  for none of its positional classes (`is_tooltip_overlay`).
- **`tooltip`** (every element; `Prop::Tooltip`, `TooltipContent`; Rust `Interactive::tooltip`): the core makes a hint
  overlay inside the element itself (`Core::set_tooltip`, odd ids, inserted directly so a component host's children
  placement never moves it), placed on top with a 4 pt gap, holding the element JS made (retained by the node, moved
  into the overlay, detached again when the prop changes). The core takes elements only: it draws no bubble, the look
  is the app's. A function given as the prop (in a development bundle an app's component is its hot proxy's memo) is
  followed by each renderer with a binding of its own (`followed` in nsh-js' `dom.rs`, `prop` in the browser runtime's
  `browser/dom.js`), so the core gets the element it gives, again whenever that changes. Reading the prop builds the
  element (`tooltip={<Tooltip>…</Tooltip>}` is a getter in a props object), so what reads a whole props object in one
  effect (a component's props, a `List`'s, a spread on a host element) leaves the props the spec types as elements,
  `tooltip` and `dragPreview` (`ELEMENT_PROPS`, `FOLLOWED` in `browser/dom.js`), to a binding of their own, made only
  where one is given and owned by the view's owner (`bind_element`, `bindElement`), as an attribute written on a host
  element has. The element is built once, replaced when what it reads itself changes and let go with the view. Read
  with the other props, it would be built again whenever one of them changes: a `Tooltip` on screen goes with the one
  replaced, and one the pointer rests for never comes, as a new hint overlay waits for the pointer to come in again.
  Two cases still build it again with other props: a function spread (`{...look()}`) that gives the element as a plain
  value, which is of that call, and an element prop under a later function spread of the same component
  (`<Button tooltip={…} {...look()}>`), as `merge` calls the function to answer each read. An element that is a hint
  overlay itself (`nsh/base`'s `Tooltip`, once its view
  made its root one) replaces the core's overlay, with its own placement, delay, look and events
  (`adopt_hint_tooltips`, each commit before the overlays are shown). Released with the element. It counts for nothing else: text skips overlays, and
  positional classes (`first:`, `last:`) skip a tooltip's overlay. Rust's element tooltips are an overlay child of the
  element (`IntoTooltip for AnyElement`), `nsh_base`'s `TooltipElement` the hint overlay itself.
- **Limits**: one surface (no window of its own); an overlay in a `HeaderItem` or `InputAccessoryView` shows in the
  surface's root view while its anchor is measured in the header's; an anchor in another root view than the overlay's
  is measured in its own. A dialog's native Escape and back handling comes before the overlays inside it.

## WebView evaluation

`WebViewRef.evaluate(script, { timeout })` (TS, `nsh-js` `components.rs`) and Rust's
`ElementRef::evaluate(script, EvaluateOptions)` run through the same request table in
`core/web_evaluation.rs`: it checks `Environment::web_evaluate`, the `webview` grant and
the limits, keeps each request's deadline (`timeout`; it sends `Command::CancelEvaluate`
when it passes), and settles the request from the internal `WebEvaluation` event a
platform replies with, never from page messages. `platform/web_evaluation.rs` and
`web_evaluation.js` hold the page wrapper (JSON result contract, polling of returned
Promises, cleanup) that every platform runs. iOS and macOS share
`nsh-platform-apple`'s `web_evaluation.rs` (WKWebView completions); Android runs it in
`WebBox.java` (`evaluateJavascript`). The platforms abort requests on a new-document
navigation, explicit navigation commands, a reloading source, renderer loss and
disposal; page-initiated same-document history updates keep them. Platforms that leave
`web_evaluate` false reject with `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`, which
`WebView.evaluateAvailable()` / `web_evaluate_available()` answers beforehand.

When a web view's web content process ends, the platform keeps the app running and
sends `onError` with `ERR_NSH_WEBVIEW_TERMINATED` (Rust `on_process_terminated`); the
next `reload()`, `load()` or new source shows a page again. Android's `WebBox` handles
`onRenderProcessGone` and makes a new WebView for it; the WebKit backends reload the
same web view.

`injectedJavaScriptBeforeContentLoaded` runs as each document starts: WebKit's user scripts and WebView2's
document-created scripts do this themselves. Android's framework has no such script, but the WebView package offers
one to androidx.webkit (`addDocumentStartJavaScript`); `WebStartScript` calls the same interfaces without the
dependency, wrapped to skip frames as on Windows. Where it cannot (before Android 9, an old WebView package), `WebBox`
writes the script into the `html` source as its first `<script>` (after a doctype, which must stay first;
`WebBox.withBefore`), as the web backend writes it into `srcdoc`, and does not run it again when that document starts,
is reloaded or comes back from the history (the URL Android reports for it: `about:blank` or its base URL; a link to
that URL is a page of its own). Every other document then gets it from `evaluateJavascript` in `onPageStarted`, which
runs after the document's first scripts; run there for the `html` document, it landed in the blank document before it
and never ran.

A ref's `sendInput` (`Command::SendInput`, where `Environment::web_input` is set) gives the page trusted input. macOS
sends the `WKWebView` AppKit events, Windows goes through the composition controller's mouse input and DevTools' key
events. Android's `WebBox.sendInput` hands the WebView itself a finger's down and up (at `getScale()`, the pixels of a
CSS pixel) and key events, past the window's dispatch, so the app's own touch and key handling never sees them. A key
event carries the US key's Linux scan code (`WebKeys`): Chromium names `KeyboardEvent.code` by it and leaves it empty
for an event without one. What no US key types is committed through the focused field's `InputConnection`.

`scrollable={false}` stops only the user scrolling the page's viewport: the page still
gets every touch (its own drag handlers, sliders and sortable lists work) and its scripts
still scroll it, as a `UIScrollView` with `scrollEnabled` off on iOS. Android and Windows
put `html { overflow: hidden !important; }` in each document (Android from `WebBox.java`
as the document starts and when the prop changes, never by keeping moves from the
WebView), Linux a user style sheet hiding the top document's overflow; macOS keeps wheel
and trackpad scrolls from the page.

Inside an app scroll view, a drag the page does not use is that scroll view's, as WebKit
leaves it to an enclosing `UIScrollView` on iOS. Android's `WebBox` keeps enclosing scroll
views from a drag over a page that scrolls; over one with `scrollable={false}` it keeps them
out only until the engine hands the drag to the page's viewport (`WebView.overScrollBy`),
which happens when no inner scroll area, cancelled touch or `touch-action` took it.
`WebBox` then lets the enclosing scroll view intercept, which cancels the page's touch.

A page's own full-screen request (`element.requestFullscreen()`, a video's full-screen
button) needs no prop or capability. iOS and macOS turn on `WKPreferences`'
`elementFullscreenEnabled` and WebKit takes the screen. Android's `WebBox` puts the view
WebView hands to `WebChromeClient.onShowCustomView` over the root view of the web view's
window (the activity's, or a modal's dialog) and hides the system bars
(`SystemUi.hideBars`) until `onHideCustomView`. While it is up, Back leaves it before
anything else (`Mounter.handleBack`, `ModalHost.backPressed`) and the status bar the app
asks for waits until it ends. Windows and Linux do not handle the request yet: WebView2
shows the element at the web view's own size, and WebKitGTK's default handler is left as
it is.



### Size classes

`horizontal_size_class()` and `vertical_size_class()` (`horizontalSizeClass()` and
`verticalSizeClass()` in TS) report `SizeClass::Compact` / `Regular` through the
existing environment signals. iOS supplies the surface's UIKit traits; unspecified
traits and other platforms classify the corresponding window dimension at 600pt.
Each axis notifies readers only when its class changes. The gallery's System demo
shows both values while resizing or rotating.
