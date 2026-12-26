# The macOS backend (AppKit)

`crates/nsh-platform-macos` renders NSH apps with AppKit views, Core Animation and CoreText. `crates/nsh-macos-host` is
its development host (`nsh run --target macos`), `crates/nsh-macos-app` the release runner of `nsh package --target
macos`. It follows the Linux backend's desktop design (`linux.md`: NSH picks views itself, scroll views keep offsets of
their own, NSH moves pages and dialogs, draws no header or dialog look of its own, `desktop={{…}}` props apply) with the iOS
backend's Apple drawing (CoreText, Core Graphics, Core Animation layers, ImageIO, `NSURLSession`, AVFoundation, WebKit).
AppKit is the macOS target and the default. Mac Catalyst (`nsh-platform-ios` on `aarch64-apple-ios-macabi`,
`--target catalyst`) is UIKit, phone-style, and only for Catalyst-specific work: its `macabi` paths and embedding in
Catalyst apps. In a checkout, `cargo run` runs the gallery here. User-facing page: `website/docs/macos.md`.

**Window model v2:** the main window this page describes is the invisible app host. It is created borderless with
`defer: true` and never shown (avoiding `NSThemeFrame` / Liquid Glass / WindowServer backing; `ensure_main_chrome`
upgrades it if ever shown): the windows the app declares with `<Window>` (each an `NSWindow` of its own) are what
shows, and a launch shows no window until the app opens one. Packaged standalone apps start the engine before
`NSApplication::run()` so engine boot and first-batch work overlap `finishLaunching`; the link or file that launched
the app (`application:openURLs:`, during `finishLaunching`) reaches it after its first render, like one opened while
it runs, as on iOS (#7342); only the development host starts once launching finished. `<Window>` orders in at the end of Batch 1 when
AppKit's content size already matches core layout. `defaultVisible` and the main window's `show()` no longer apply.

## Building and checking

The crates need Xcode's command line tools (the macOS SDK and clang). QuickJS uses its bundled Rust bindings for
`aarch64-apple-darwin` and `x86_64-apple-darwin`. Off macOS the platform crates are empty (like
the other platform crates off their targets). They are built for the machine itself, so the CLI finds them in
`target/<profile>` and builds them first in a checkout; `cargo xtask dist` puts them in `dist/nsh/runtime/macos/`.

```sh
cargo clippy -p nsh-platform-macos -p nsh-macos-host -p nsh-macos-app --all-targets --features nsh-platform-macos/dev
cargo test -p nsh-platform-macos --features dev   # needs no window server: tests do not start AppKit
cargo build -p nsh-macos-host                     # ./target/debug/nsh-macos-host
cargo test -p nsh-platform-macos --test native -- --ignored # desktop session required
# A hosted native component keeps its size when glass activates Auto Layout:
NSH_NATIVE_LAYOUT_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored
# Host bounds scaling, composed with NSH scroll zoom:
NSH_VIEW_SCALE_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored
# Editor/RichEditor focus restoration and stale-target checks:
NSH_MODAL_FOCUS_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored
# A mask image keeps the view's differing corners clipped (tests/native/mask_corners.rs):
NSH_MASK_CORNERS_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored
# A navigator taken away whole frees its stack and pages, also a JS one whose pages are deleted after its stack (tests/native/navigation_unmount.rs):
NSH_NAVIGATION_UNMOUNT_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored
# Nested hover/popover cursor tracking checks:
NSH_HOVER_CURSOR_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored
# Click-through tooltip PopupPanels and deactivation hover clearing checks (tests/native/tooltip_hover.rs):
NSH_TOOLTIP_HOVER_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored
# A cut text shows all of itself while the pointer rests on it, and is a leaf until then (tests/native/cut_text.rs):
NSH_CUT_TEXT_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored
# Tooltips along a toolbar show in one panel; prints how long each takes (tests/native/tooltip_panel_reuse.rs):
NSH_TOOLTIP_PANEL_REUSE_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored
# The user's own presses close no overlay of an app a test drives (tests/native/user_presses.rs, needs dev):
NSH_USER_PRESSES_CHECK_ONLY=1 cargo test -p nsh-platform-macos --features dev --test native -- --ignored
# An overlay opening leaves the keyboard focus where it is (tests/native/overlay_open_focus.rs):
NSH_OVERLAY_OPEN_FOCUS_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored
# Settled LayoutAnimation, transform transition and AnimatedValue hover repick checks:
NSH_TRANSITION_HOVER_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored
# A deleted view is forgotten by hover and gesture tracking (tests/native/deleted_tracking.rs, needs dev):
NSH_DELETED_TRACKING_CHECK_ONLY=1 cargo test -p nsh-platform-macos --features dev --test native -- --ignored
# A batch's scroll items find sticky cells by node id and keep them pinned (tests/native/sticky_lookup.rs, needs dev):
NSH_STICKY_LOOKUP_CHECK_ONLY=1 cargo test -p nsh-platform-macos --features dev --test native -- --ignored
# A nested horizontal scroll view keeps its bar on the visible part's bottom (tests/native/nested_indicator.rs):
NSH_NESTED_INDICATOR_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored
# A glide or a spring back that ends past content that shrank meanwhile goes back to its end (tests/native/shrunk_scroll.rs):
NSH_SHRUNK_SCROLL_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored
# One app's tray removal leaves the tray another app took over (tests/native/tray_owner.rs):
NSH_TRAY_OWNER_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored
# A tray set again while its menu is open updates the open menu, whose clicks run once (tests/native/tray_menu_update.rs):
NSH_TRAY_MENU_UPDATE_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored
# Inputs draw their text and placeholders in the inherited fontSmoothing (tests/native/input_smoothing.rs):
NSH_INPUT_SMOOTHING_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored
# What an app answers when the system or a script asks it to quit; shows no window (tests/native/quit_answer.rs):
NSH_QUIT_ANSWER_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored
# ScreenEffect and ScreenTransition mounted on a <Window>'s first frame move onto the window root (tests/native/window_screen_effect.rs):
NSH_WINDOW_SCREEN_EFFECT_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native -- --ignored
# Mounting rows that are not virtualized, measured alone (tests/native/mount.rs):
NSH_MOUNT_BENCH_ONLY=1 cargo test --release -p nsh-platform-macos --test native -- --ignored
```

Features: `js` (default; JS apps; without it the crate only runs Rust apps and links no QuickJS) and `dev` (the dev
server client, log forwarding, the error overlay: `dev.rs`). The runtime needs macOS 14 (`NSView`'s display links).

## Dialog fades

Closing a modal restores the previous keyboard focus inside the remaining scope when no other control has
taken it. Editor and RichEditor caret sinks reject pointer targeting but still receive keyboard focus;
restoration checks keyboard visibility, attachment and exit state independently of pointer targeting.
Hidden or removed inputs stay unfocused.

A dialog's ordinary fade out retains its native view hierarchy until the animation ends, so AppKit keeps
compositing glass and backdrop materials. It leaves the input scope immediately; reopening a retained modal
finishes its previous fade before presenting it again. Slide and shader transitions keep their snapshot path.

## Short pointer presses and hosted inputs

Short completed presses (`< 64 ms`, including trackpad tap-to-click where AppKit
delivers `LeftMouseDown` and `LeftMouseUp` in the same RunLoop turn) clear the
platform view's local `PRESSED` bit immediately at release and ask `nsh-core`
(`Core::release_states_after`, driven by `Driver::due()`) to hold `:active`
feedback for the remainder of the 64 ms pulse. Press and touch callbacks still
run at release, a subsequent press or cancellation supersedes any pending
impulse in the core, and no `NshView` references or timers remain on the main
thread. Reduced motion and the native test driver release immediately; the
headless driver's manual clock is unchanged.

Primary pointer events over hosted AppKit views (`NSTextField`, `NSTextView`,
`NshInputPad`, `WKWebView`) are observed through a surface-local `NSEvent`
monitor (`input::install`) before AppKit's responder/modal tracking consumes
them, keeping `:active`, pointer modality, momentum cancellation and
`PressOutside` overlay dismissal consistent with ordinary `NshView` targets.
A press on an input's editor or its pad is the `Input`'s when it listens, after
the focus AppKit gives the editor, and no view around it hears it
(`tests/native/input_press.rs`, `NSH_INPUT_PRESS_CHECK_ONLY=1`).
AppKit supplies the field editor of a masked input. A primary click on that
editor goes through the input pad's `track_press`, which forwards the original
event and observes the release even when the editor consumes it. This keeps
the caret in the field and lets the cursor change as the mouse leaves.
`InputState::track_press` wraps an input editor's `mouseDown:` (AppKit's modal
tracking of the press) and applies `selectTextOnFocus` once tracking ends: a plain
click that focused the input selects its text, while a drag, a double click or a
Shift-click keeps the selection the user made, and a click on a focused input
places the caret. Focus that arrives any other way (Tab, `focus()`, `autoFocus`)
selects as it arrives. Nothing waits for JS; an app that wants another range on
focus sets it from `onFocus`, which applies once the engine answers.

A single-line field has an editor, and with it a selection and an undo history, only while it is edited.
`InputState::left_selection` keeps the selection its editing ended with, so `insertText` on an unfocused field goes
over it (`insert_unedited`), and the caret after the text is where the next focus starts. A value the app sets makes it
a caret at its end, as in an edited field: the range is another text by then. An offset inside a character takes the
whole of it for a range and goes before it for a caret (`whole_characters`), as nothing else rounds it here
(`tests/native/inserted_text.rs`, `NSH_INSERTED_TEXT_CHECK_ONLY=1`).

The ordinary-window checks in `tests/native/tap_feedback.rs`
(`NSH_TAP_FEEDBACK_CHECK_ONLY=1`; `NSH_TAP_FEEDBACK_PLAIN_ONLY=1` without a
screen) and `tests/native/focus_selection.rs`
(`NSH_FOCUS_SELECTION_CHECK_ONLY=1`) cover both paths.

## Nested shaders

When a nested shader's GPU frame arrives, content readers around it take their pictures again. Screen-effect
outputs are excluded from those pictures and do not invalidate content readers, avoiding feedback between static
screen effects. Animated nested shaders still require the existing CPU picture and upload on each changed frame.

## Table accessibility

`Table` and `Grid` roles expose `AXTable`, as WebKit maps tables for VoiceOver. Declared `Row` views expose
`AXRow`, and `Cell` and `ColumnHeader` views expose `AXCell`. Press handlers keep their `AXPress` action without
changing a declared role. Labels and the text children of rows and cells keep their existing behavior.

`access/table.rs` derives the rows, columns, visible rows and cells, selected rows, headers and cell lookup from
the mounted hierarchy when an accessibility client asks. It walks through row groups and layout wrappers, stops
at nested tables, and respects hidden or folded content. Each row's `AXIndex` and each cell's row and column
index range follow tree order, starting at zero and including header rows. Each cell spans one row and column.
Only mounted rows participate, including offscreen rows; a virtualized list's unmounted data has no AX objects.

Columns are stable `NSAccessibilityElement` objects with weak links to their table. They report their cells and
header live, so retained columns follow changes without retaining the surface. The table's header is the first
row containing column headers, and each column and cell links to its column headers. The ordinary-window
`accessibility` test reads these relationships through `NSAccessibility`, including clipping, hiding and row presses.

## Architecture

Web view downloads (`native.rs`) are opt-in through `onDownload`. Response policy uses WebKit's MIME support
flag when it does not select a download, preserving the default cancellation of unshowable types. A response
converted into a download suppresses only its own `WebKitErrorDomain` 102 navigation failure. Downloads are
tracked from adoption through completion or failure; dropping `WebHost` cancels all active `WKDownload`s and
removes their directories in cancellation completion handlers, after WebKit stops writing. Completed files
belong to the app, which owns retention and its storage budget. The navigation delegate checks only where a
download begins and WebKit follows its redirects itself, so the shared `WKDownloadDelegate`
(`nsh-platform-apple` `web_download.rs`) asks the transport's `Allows` (the same check as a top-level navigation)
before each redirect and cancels one the grant does not allow, reporting it to the core as a refused offer.

- **One view per node, with pure-leaf `CALayer` boxing.** Each node is an `NshView` (`view.rs`, a flipped,
  layer-backed `NSView` subclass holding the node's `ViewState`), except plain non-interactive leaf `Text`s and
  default-prop plain `View`s inside a parent that holds only leaf children (`takes_leaves`), which render directly as
  sublayers (`cell_box`) without inserting an `NSView` (deferring both backing layers and
  `setTranslatesAutoresizingMaskIntoConstraints(false)` / `_NSViewLayoutAux` until a view is actually attached;
  mixing with a non-leaf sibling materializes them together in z-order). A box draws a solid background, one corner
  radius, and one solid side or two facing ones around square corners (`decor::BoxBorder`: a plain layer per side), so a row
  with a rule stays a box. Styles come after their `Insert` in a batch: `Mounter::begin_batch` reads them first, so
  that a view or text a leaf's layer cannot show goes in as a view at once. A text that only hears the mouse coming and
  going (`leaf_events`), as every text that can be cut does, stays a leaf until its hint is made. A deleted text that
  never was more than a leaf is reset and kept for the next text created (`NshView::recycle`, up to 1024 a surface): freeing an `NSView`
  costs more than all else its release does. Native, web and video holders keep mask
  translation on so Auto Layout can size their hosted views from the holder's frame (#7199).
  The core lays everything out: a view sits at
  its frame (`place()`: the origin, a sticky shift, mirrored lists), and its transform and opacity are its layer's.
  AppKit resets a layer-backed view's anchor, position and transform when it moves the view, so `place()` sets them
  again every time, with the anchor at the top left (transforms are conjugated around the transform origin).
- **`visibility: hidden` hides the `NSView`** (`NshView::sync_hidden`), as the iOS backend hides its `UIView`, not only
  its layer: a view whose layer alone is hidden stays in AppKit's responder chain, key view loop and tracking areas,
  and counts as seen (`sight.rs`), so what changes in it is drawn. The subtree keeps its frames (a scroll view its
  offset) and draws what changed once it shows; the focus inside it goes to the root. Navigation hides views too (a
  screen under the top one, a header item other than the `header`): the `NSView` is hidden while either hides it.
- **Children live in a container** when the view needs one: scroll views always (a moving offset is the
  container layer's `sublayerTransform`, so a scroll frame is one layer write; the container's bounds origin takes
  it, as `NSClipView` scrolls, once the scroll settles; a press and anything that asks AppKit where a view is
  commit first). Since `setBoundsOrigin:` walks the subtree, views without inputs also wait for a quiet frame,
  up to a second. With inputs, a continuing animation must not delay the commit: AppKit can leave a newly visible
  field's text blank until the bounds catch up. Editing, composing or hosting an input pad above transforms needs
  live bounds instead (a caretless keyboard sink rides the layer until composition). Zoomable views update the
  bounds (their size is the frame's over the zoom scale) on each move and zoom. `view.rs` tracks
  inputs and nested scroll views as subtrees are inserted and removed, without
  searching descendants on scroll frames. Views that clip
  their children and cast a shadow also use containers (clipping a layer clips its shadow). Hosted AppKit views
  (text fields, videos, web views) are `ViewState::natives`, above the children; hit testing follows the AppKit order
  of hosted views and children.
  An appended child goes below the lowest subview that is not NSH's (a hosted view, or one a host app added itself),
  which a scan of the subviews finds; the view or container remembers whether such a view can have come in since a
  scan last found none (`didAddSubview:`, and `setSubviews:` / `replaceSubview:with:` whatever they bring), and appends
  skip the scan until then (`view.rs` `first_foreign`), so mounting N children no longer scans N² subviews. Backdrops use a mutable
  `identifier`, so their holders conservatively keep scanning, as do holders of hosted views.
  A subtree a batch deletes leaves the window with its root, in one `removeFromSuperview`: a deleted view whose
  parent the same batch deletes stays in it (`Mounter::begin_batch`), except a modal or header item, shown elsewhere.
  A deleted view's frame callbacks end with it (`scroll::deleted`, `shader::deleted`, and `transition::deleted` unless
  a removal animation runs first): a deleted scroll view's refresh spinner stops turning, as the core never ends a
  deleted view's refresh, so its frame callback ends with the motion it has left and the view is freed
  (`release_later`) and the display link can rest (`tests/native/deleted_scroll.rs`, `NSH_DELETED_SCROLL_CHECK_ONLY=1`).
  Its hover and gesture tracking ends with it too (`input::deleted`: the tables are keyed by node id, which the core never
  updates after a delete; `tests/native/deleted_tracking.rs`, `NSH_DELETED_TRACKING_CHECK_ONLY=1` with `--features dev`).
  What is selected in a view a batch deletes or removes goes as that batch ends (`Mounter::taken_out`, `text::end_batch`,
  `selectable_view::end_batch`): the view lives on until it is freed, frames later, or until JS lets go of it, and Cmd+C
  and the Services would copy from it meanwhile. A row animating out of a selectable view is no longer one of its texts.
- **Web views and videos are views among the others**, so window composition needs no surfaces of its own (unlike
  Windows' child windows): a `WKWebView` is a layer-backed subview of its node's view, and the layer WebKit's process
  draws into is composited by Core Animation with the rest. What is above it in the view tree draws over it (later
  siblings, dialogs; the dev status line, error overlay and FPS HUD are above the
  root), and its ancestors' clipping (corner radii, masks), opacity, transforms, hiding and scroll offsets apply to
  it. AppKit's input and in-process rendering do not follow the layers: the root's `hitTest:` decides with NSH's
  picking (Input, below), a page under a transformed ancestor is drawn transformed but gets mouse positions as if it
  were not, and `renderInContext:` leaves pages and videos out (leaving pages and dialogs take the live views
  along; the test agent's screenshots show pages, which WebKit draws for `cacheDisplayInRect:`, but not videos). `NSAlert`s, sheets or shown on their own, are windows of their own, above everything.
- **Drawing**: Core Animation draws backgrounds, borders, corners, shadows, gradients and images (`decor.rs`,
  `visual.rs`, `image.rs`, the iOS backend's design), and a view's `mixBlendMode` as its layer's `compositingFilter`.
  Text and canvas views draw into a **content layer** of their own
  (`NshView::redraw`: a plain `CALayer` sublayer whose delegate draws in `drawLayer:inContext:`, above the decoration
  behind the view and below its children); no view uses `drawRect:`, every view uses `updateLayer` and gets no backing
  store. Implicit animations are off for every change NSH makes (`surface::quiet`; the content layer's delegate
  answers no action). Content layers include the host's bounds scale in their backing density; NSH's transforms
  and scroll zooms compose with it through the existing quantized sharpening path, without counting zoom twice.
  Images, shader frames and transition snapshots use `view::backing_scale_of`, the device pixels per point in
  the view's coordinates. Content layers refresh when created, reattached or notified of backing changes;
  changing only a host ancestor's bounds later does not itself trigger a redraw.
  A backdrop (a material from `macos={{ backdrop }}`, glass or a blur) is the view's first
  subview, below its fill layer and effects; see "Not implemented, or different".
- **Why not `drawRect:`**: `drawRect:` views are redrawn by AppKit's display pass whenever a scroll moves their
  container; plain content layers are not, and are drawn again only when their content or size changes. A canvas
  that paints often draws asynchronously (`canvas.rs` `Cadence`), one with a long static part keeps it as a
  `CGLayer`. Shorter drawings with a small source-over animated suffix can instead keep that suffix in a small
  sibling content layer (`canvas.rs` `layer_split`, `NshView::update_canvas_overlay`). Animated values redraw only
  that surface; a new drawing redraws both. The geometry scan includes every suffix paint, including constant
  shapes after animated ones. Complex compositing, unbounded or large suffixes, and long prefixes use the existing
  path. An unsplit canvas whose visible operations cover less than three quarters of the view sizes its content layer
  to their 32-point-tile-aligned bounds (`CanvasState::content_bounds`, translating the context by `-frame.origin`),
  and a canvas that paints nothing visible removes its content layer instead of allocating a backing store. Both
  surfaces follow the view's clipping, opacity, scale and visibility. Contents stay in the screen's format.
- **A long panned canvas is composited from tiles** (`canvas/tiles.rs`, planned by `nsh_core::canvas::tiles`): a
  drawing panned as a whole by a slot `translate` (maybe zoomed by a slot `scale` right after it) with at least
  `MIN_TILED_OPS` operations after the pan has no content layer. Its content is rasterized in 256-pixel tiles on a
  global queue (one job per core, 4 to 8 at once, the nearest to the view's center first), each a `CGImage` in a sublayer of a
  container whose transform is the pan and zoom, under a layer clipping to the view. A pan or zoom frame sets that
  transform and plans the visible tiles, without replaying anything on the main thread; missing tiles are stood in
  for by other levels' or the previous drawing's, and the level follows the zoom once it rests `SETTLE_MS`. Other
  slots (a line width following the zoom) show once they rest `SETTLE_MS` too, so an animation does not discard
  tiles every frame; then, as for a loaded image, the tiles are rasterized again (the old ones showing meanwhile).
  A tile replays every operation that sets the state but only the paints whose bounds meet it (`PaintIndex`, built
  once per drawing and slot values by the first job; unbounded paints, under a shadow or another composite
  operation, are in every tile), with image parts and text lines kept from tile to tile in a pool of caches.
  `Replay` saves the context's graphics state for a `save` only once a clip follows in it: only clips change that
  state for later operations, and thousands of saves contend between the tile jobs.
  The tile budget follows the view (`budget_for`: three times the visible tiles at the zoom's level, 64 to 512 MiB), so
  a Retina window's tiles are rasterized at the zoom's own level; only a view too large for the cap shows a coarser one.
  `NSH_CANVAS_TILES=0` turns tiles off; shorter drawings keep the `PAN_MARGIN` layer that moves with the pan.
- **Canvas text is laid out once** (`canvas/lines.rs`): a canvas keeps the `CTLine` of each text and font it
  draws, and the fonts, as Windows and Linux keep their DirectWrite / Pango layouts. The line takes its color from
  the context, so a fill or stroke in any color reuses it. A new drawing keeps only the lines the previous one drew,
  at most 1024 per canvas; registering a font drops them all. Before, every paint made a font, an attributed string
  and a line per text on the main thread, most of a text-heavy canvas's replay while a window resizes.
- **No masks on what scrolls, where avoidable** (`visual.rs`): the window server pays for a mask on every frame its
  layer moves, so shadows and inset shadows avoid masks where their background allows.
- **Out-of-sight content is not drawn** (`Mounter::draw_when_shown`): text and canvases whose content changes (a
  canvas's animated values on every frame while they run) are drawn only if some of the view can be seen, else when it
  shows (after scrolls, batches, a resize of the root, even one whose layout changes nothing, and the frames in which a
  view moved, was hidden or shown, or a scroll offset changed: `sight.rs`; a view out of the tree waits until it is
  inserted and shows). Seen is `NshView::shown`'s walk up the
  tree (`sight.rs`; a pass over many views shares what it found of their ancestors), not AppKit's `visibleRect`: only ancestors that clip their children (`overflow:
  hidden`, scroll views, stacks, images, inputs) and the root cut a view off, and what overflows any other ancestor
  shows, as in CSS (a label centered on a zero-width anchor: cut at every ancestor, as `visibleRect` cuts, its text was
  never drawn while its background, a layer property, showed). Lists keep rows out of sight, hidden screens stay
  mounted, and a content layer, unlike AppKit's lazy `drawRect:`, would otherwise draw them all at once (the Stocks
  demo's pulsing sparklines redrew all 22 rows at 120 Hz). A canvas in sight redraws only the area its changed values
  cover (`NshView::redraw_rect`: `setNeedsDisplayInRect:` on the content layer; `docs/dev/canvas.md`, "Partial
  redraws").
- **Trackpad scrolls are shown in step with the display** (`scroll.rs`, `Resampled`): gesture events are resampled to
  the display's frames (a glide sets each frame's offset itself). Mouse wheels (no phases) still move at once, as
  AppKit's; on a `smoothWheel` view they glide on the curve every desktop shares (`nsh_core::scroll::wheel_glide`,
  Chromium's) and on a `wheelMomentum` one with that module's momentum, unless the system reduces motion, and a
  view's `wheelLineHeight` replaces AppKit's 10-point line.
  Precise scrolls outside a gesture never glide. Anything else that moves the view (a drag, an animated scroll, a
  spring back) first shows where the events got to (`settle`).
- **Trackpads stretch content past the edges as `NSScrollView` does** (`scroll.rs`, `gesture_move`): a twentieth of
  the fingers' travel past the edge, AppKit's `_NSElasticDeltaForReboundDelta` on macOS 26 (tabulated, and measured
  with an `NSScrollView` logging its events: 300 points of the fingers' deltas past the top showed 15, 719 showed 37;
  WebKit's rubber band adds up the same deltas, which `scrollingDeltaY` and the public
  `kCGScrollWheelEventPointDeltaAxis1` carry). A move back towards the content takes the stretch back one to one, and
  fingers that touch stretched content go on from where it shows (`unstretched`). A view that pulls to refresh is less
  stiff past its top short of its threshold, as AppKit's refresh controller: the fingers' moves divided by
  `0.1 + 0.9 p^4` of the share `p` of the threshold shown, which takes 5.6 times the threshold to reach it
  (`stretch_for`).
- **A flick glides as `NSScrollView`'s do** (`scroll.rs`, `GestureSpeed`, `Phase::Coast`, `glide_at`): an `NSScrollView`
  (responsive scrolling) glides on its own when the fingers lift rather than following the system's momentum events, and
  so does NSH. AppKit's two halves were tabulated on macOS 26 by calling them from a script and checked by hand with a
  trackpad, hooked in a test process beside a live `NSScrollView`. The speed is `_NSScrollingConcurrentEventMonitor`'s
  `velocity`: each event counts along the axis it moves most along (vertically when both are equal) as its move over the
  time since the last event taken, which is all of the speed where there is none yet or it turns, and otherwise four
  fifths of it, the rest the speed so far; an event within 2 ms of the last one taken is left out, and one 200 ms or
  more after it starts over from 0. Resting fingers send events that move by 0, so a stop before the lift leaves next to
  nothing. It gave the speed `NSScrollView`'s glides started at in 72 of 74 flicks. The glide is
  `_NSScrollingMomentumCatesCalculator`'s, each axis on its own: at `v` points per second it lasts `cbrt(v / 4000)`
  seconds, its speed falling as the cube of the time left, so it goes `v T / 4`; each of the 121 glides hooked away from
  the edges was headed within a point of where it puts them. In 70 of those flicks the system's momentum events, which
  NSH followed before, took the content 3.8 times as far for light ones (under 2 points per ms; medians), 1.9 times for
  medium and 1.1 times for strong ones. NSH starts the glide when the system's momentum begins rather than at the lift:
  the system sends it when fingers lift moving (within 13 ms in every flick measured), so gestures without it
  (`nsh test`'s scrolls, synthesized events) still stop where the fingers leave them; in the two hand flicks without it,
  AppKit's glides went 0 and 18 points. The glide goes on from where the fingers left the content as the frames show it,
  the momentum's events move nothing, `onMomentumStart` comes as it begins and `onMomentumEnd` and `onScrollEnd` as it
  ends. It stops where it shows if the system's momentum ends first, as `NSScrollView`'s did by hand both when fingers
  touched the trackpad (for fingers that rest there the momentum's end is all the system sends) and when the momentum
  ran out early in fast flicks (with 13 to 37 points of the glide left), and at a mouse press anywhere. Not copied:
  AppKit kept no speed for a gesture whose first move came within 2 ms of its start (one flick of 74 lost its glide),
  and once counted a momentum event already queued at the lift.
- **Content springs back from past the edges as in `NSScrollView`** (`scroll.rs`, `Motion::Spring`), on AppKit's
  spring, `_NSElasticDeltaForTimeDelta` (tabulated on macOS 26, the function WebKit's rubber band calls): content `x0`
  past the edge moving at `v` is `(x0 + 0.31 v t) e^(-t / 80 ms)` past it `t` later. Let go past an edge, the content
  springs back from where it shows at the fingers' speed as they lift (`GestureSpeed`: none after a stop; at rest it
  falls as `e^(-t / 80 ms)`), with `onScrollEnd` at the end; moving back in fast enough that a glide from there would
  take it past the edge, it glides in instead, as AppKit's glide calculator takes it on from past an edge (`let_go`).
  A glide that runs into an edge of a view that bounces leaves it at its speed there and springs back, as the
  calculator does (tabulated: from the edge, at the curve's speed there), and `onMomentumEnd` and `onScrollEnd` come
  when the content is back. Measured against `NSScrollView` with a trackpad on a 120 Hz display, run into the top at
  12.8 points per ms it went 114 points past (about 9 points for each point per ms), out in about 70 ms, back to a
  tenth of that by about 390 ms (at any speed) and within a point by about 600 ms. A view with `bounces: false` stops
  its glide at the edge, which ends it. Content that shrinks while the view glides or springs back can leave the motion
  to end past its new end: the frame that ends it asks for one more, which takes the offset back.
- **One hop per commit.** The engine runs on its own thread; its sink queues each commit and wakes the main queue once
  (`DispatchQueue::main`), and the main thread applies every queued batch in order (`surface.rs`, `mount.rs`).
  While native animations or the platform's own (a scroll glide, a zoom) run, batches are spread over frames so a
  scroll's frames are not delayed (`FRAME_BATCHES`), always in order; a resize applies the waiting ones first.
  Two things that use frames do not make batches wait, as a window that does not show gets no display frames and
  every held batch then waited for the deadline timer (`LATE`): freeing the views a batch deleted
  (`release_later`, `Surface::add_release_callback`), and an image whose wait for its size ended because it got one
  in its batch or was deleted (`image::SizeWait`). An image that still has no size holds batches until the next
  frame loads it at its natural size, as before.
  Dispatched closures must be `Send`, so they find their surface by key in a thread-local map; no globals are shared
  between surfaces.
- **Resizes are shown at once** (`Surface::await_layout`, the one place the main thread waits for the engine): when the
  window resizes the root (`Surface::resized`) or a window of the app's own resizes its root (`window::resized`), the
  main thread waits for the layout at the new size (the engine reports it after its commit: `MountSink::resized`,
  `MountSink::root_resized` for a window's root), at most 16 ms, and applies it before AppKit draws the window. AppKit's animated
  resizes (zoom, the green button, a double click on the title bar, an animated `setBounds`) and live resizes take this path, so the window
  never grows around stale content. An engine that misses the deadline (JS busy) is not waited for again until it
  reports a resize done, so a busy app resizes as before.
  A content layer given a new size is drawn again only once it can be seen (`NshView::content_resized`, then
  `Mounter::revisit`), not by `needsDisplayOnBoundsChange`: Core Animation draws every marked layer, seen or not, so
  each resize would draw again all the text a long page had ever shown.
  During a live resize, the new frames of plain views (`View`, `Text`) out of sight wait in `Mounter::unplaced`:
  each batch places those that can be seen, with what overflows them, where they are or where they go (`Mounter::place_shown`; where they go is
  the frames the layout gave, `view::Planned`: left in place, a view leaving the screen would stay over what took its place) and
  the resize's end places the rest (`viewDidEndLiveResize`). Moving a view costs the main thread and Core Animation's
  commit whether it shows or not.
  A text's content layer keeps its picture through another size that still covers it (`text::draws_the_same`,
  `kCAGravityBottomLeft`, the visual top left under the flipped host layer); a picture drawn in a layer smaller than its
  box (`DrawnText::cut`), whether still waiting to be placed or at the start of a `LayoutAnimation`, draws again as it
  grows. A text that only changed colors or hidden runs in the same layout redraws only the lines of what changed,
  across the view (`text::damage`, through `NshView::redraw_rect`).
  Where the app has not drawn yet, the surface's background shows: the app's top view's opaque background when it
  fills the root (`system.rs`), else white / neutral-950 by the scheme.
- **Text is typeset on the engine thread** by CoreText (`text.rs`, the iOS engine with `NSFont`); the main thread
  draws the finished `CTLine`s. A final layout is made when first read (`CoreTextLayout`), so text nothing shows is
  not typeset twice; when that read is the main thread's, it holds the text's lock for the time of one layout. Once
  its lines exist the layout lets go of what typeset them, so a laid-out text keeps only its lines after the core
  releases its prepared text. Texts with attachments are made at once on the engine.
- **Texts are painted off the main thread** (`text/raster.rs`): a content layer's delegate draws during Core
  Animation's commit, so a page of new texts would spend its first frame there. The engine thread paints each
  batch's new or re-laid-out visible texts (culling descendants outside clipping/scroll ancestors' viewports plus a
  64 pt margin using live scroll offsets from `Surface::raster_scrolls`) at their tight ink bounds (`CoreTextLayout::tight`
  + `paint_margins`, clamped to the view's remembered size) into dynamic-width IOSurface atlases (`[512, 1024, 2048]`
  px wide, `ATLAS_STEP = 32` px tall) at the window's backing scale (`text::prerender_into`, spread over a few threads)
  before the batch leaves. A batch with 64 or more texts of new views in atlases leaves once each has its place, and is painted
  while the main thread puts its views in; `Mounter::end_batch` waits for the painting (`raster::Painting`) after the
  pictures are set and before Core Animation's commit, so no frame shows a text that is not painted. The main thread
  sets a surface as the content layer's `contents` with `kCAGravityBottomLeft` + `contentsRect` when the text draws
  (`text::show_raster`), while same-layout updates at the same size keep the partial recolor path. Whatever a raster
  cannot know draws in the commit as before: a layer of
  another size or density, a selection, an animated or transitioning color, and every later redraw. A text out of sight
  when its batch is applied (or resized while `cut`) drops its pending raster and clears its content layer's outdated
  `contents` (resetting `contentsRect` to the unit rect), so an unscaled `kCAGravityBottomLeft` picture cannot protrude
  past a resized box into the viewport or keep pinning an old atlas. The surfaces come from a pool by pixel size (up to 64 MB; making one is a
  call into the kernel, and a recycled cell paints at the size it had), painted into again once neither a layer nor the
  window server holds them. Once no batch came for a second, the kept surfaces nothing shows are made volatile, so a
  closed window's texts stop counting as the app's memory and the system may take it back under pressure; a surface is
  made non-volatile again before it is painted into.
- **Frames**: native animations, JS frame requests, scroll glides and transitions run on one display link per surface
  (`NSView::displayLinkWithTarget_selector`) while something animates, which drives every window of the surface, the
  app's own (`Window.open`) too. AppKit fires a view's link only while some of the view's window shows on a screen
  (`pitfalls.md`), so the link is made from the root view of a window that shows (`window::link_root`; the choice is
  `window::link_window`): the main window's root (the surface's, an embedded `AppView`'s in its host's window) while
  that window shows, as always; else, the host hidden (a tray app keeps no host window), minimized or
  covered, the root of a window of the app's own that shows, the key one first, then the one the link follows now,
  then any. While none shows, the link stays where it is. A window shows (`window::Sight::seen`) while it is ordered
  in, its app not hidden, not minimized, on a screen and its `occlusionState` `Visible` (not wholly covered, the
  screen not locked; the window server sets it a moment after the window is ordered in or out). The choice is checked
  where the link starts, resumes or keeps running (`Surface::ensure_ticking`), on each window's notifications of being
  shown, hidden, minimized, covered or uncovered, moved to another screen or made key (`window_state.rs`), and when a
  window of the app's own closes (`Surface::follow_windows`): a link made from a window that is no longer the one is
  made again from the right one while it runs (a paused one goes, and the next start makes it there). Its
  `preferredFrameRateRange` asks for the `maximumFramesPerSecond` of the screen of the window it follows, or less
  while everything that wants frames asked for a lower rate (`frameRate`, `animationFrameRate`: `animation.md` "Frame
  rate"): `Surface::frame_rate` folds the graph's rate with the frame callbacks that report one (`Surface::cap_frame`,
  a view's keyframes alone); anything else (a JS frame request, a batch waiting, a transition, a scroll glide) wants
  the screen's highest. The range (`frame_rate_range`) is set when the link is made, starts or resumes, whenever the
  folded rate changes, and when that screen refreshes at another highest rate than the range was made for
  (`Surface::follow_screen`, checked each frame). No link fires while none of the surface's windows shows or the
  screen is locked. Frame callbacks report what they have left (`Next`: done, drawing only, or a deadline), and
  `Surface::keep_deadline` keeps the earliest deadline (the graph's, a callback's, a batch waiting for a frame) with
  one main-queue timer 50 ms past it: if no frame ran since it came due, it runs one, so animations end and report it
  on time without frames ("Deadlines" in docs/dev/animation.md). Drawing-only work (an endless animation, a shader, a
  JS frame request, a trackpad gesture's resampled offsets) waits for the link.
- **Embedding**: `AppView` (`app.rs`) is one surface as a view. One placed in another view's content (not its
  window's content view) passes a scroll that begins where none of its scroll views can move up the responder chain,
  so the host scrolls (`input::forwards_scroll`). `run_app` opens one in a window with a standard menu
  (About, Hide, Quit; Edit's undo / redo / cut / copy / paste / select all, which fields answer; Minimize, Zoom, Enter
  Full Screen, Close: items of those roles, `chrome::role_item`, labelled in the language the app
  shows, as its role-only menu items are; the core sends `DesktopCommand::SetMenuLabels` when that language changes
  (`nsh/i18n`), rebuilding both and the tray menu (`chrome::relabel`)), titled with `AppOptions::title`: `name_app` sets the main bundle's `CFBundleName` to it, as the
  menu bar shows that (the development host has no bundle unless crates register macOS assets, in which case `nsh run`
  wraps it in `.nsh/macos/NshDev.app` with `Contents/Resources/nsh/assets/`; `nsh run` passes it the app's name with `--name`; its
  usage descriptions are the `__TEXT,__info_plist` section `crates/nsh-macos-host/Info.plist` is embedded as, which
  AppKit reads for an executable outside a bundle: WebKit hides `navigator.mediaDevices` from an app without them). For the
  same reason the host has no icon of its own: `AppOptions::icon` (`--icon <png>`, which `nsh run` and `nsh test` pass
  from nsh.json `"icon"` for macOS; for a Rust app, which `nsh run` runs with the release runner in place, its
  `app.json` `icon`, read only then) becomes `applicationIconImage` before the window shows, so the Dock, the app
  switcher and the notifications show the app's (`set_app_icon`); a packaged app's bundle carries its own. The app
  host is made and never ordered in; the windows the app declares with `<Window>` are what shows. A window opens
  centered where AppKit centers a new one, or on `AppOptions::display`: a `WindowDisplay::Index` of
  `NSScreen.screens` (the host's one-based `--display <n>`) or `WindowDisplay::Secondary` (`--display secondary`,
  `nsh test`'s default: the first display besides the primary one whose frame is not the primary's, as a mirror's
  is; the primary one when there is no other). With `AppOptions::keep_size` (the host's `--keep-window-size`, which
  `nsh test` passes) a window's `constrainFrameRect:toScreen:` (it is an `NshWindow`) returns the frame as
  it is: AppKit would shrink a window taller than its screen when it shows it, and a test's window keeps the size the
  test opens it at on a shorter secondary display. nsh.json `window` supplies launch defaults for the first app
  window (its attributes, size, place, display and mode; with `restoreBounds` the placement the engine kept in the
  app's storage, which the runner reads first). A window takes the mode it opens in as `setMode` does: a zoom leaves
  a window ordered out, but AppKit shows a window that enters full screen, so a hidden window (one `hide()` hid,
  also while it leaves full screen to be ordered out, a new `Window.open` one before its first frame) holds a full
  screen `setMode` or `setPlacement` asks for (`Watch::full_screen_on_show`), its state reading the mode, and enters
  it once it is ordered in and no transition animates (`window_state::shown`): the first `show()` / `focus()`, a link
  (`application:openURLs:`) or the Dock's reopen (`window::main_shown`); a window ordered in elsewhere (an embedding
  app's own) enters it on the notification of its order-in (`NSWindowDidChangeOcclusionStateNotification`).
  `defaultVisible` is ignored with a build warning: the host never shows, and an app that starts without a window opens
  none. An error reports through the app; a reload leaves the open windows as they are.
  The standalone event loop follows the app's last-window policy: with the platform default macOS keeps running with
  no windows; `windowWillClose:` closes only that NSWindow. `set_ui_sets`
  serves the UI sets beside the runtime's modules (`nsh/base` by default; an app with Rust components of its own passes
  `nsh_base::registry()` and its sets). With `AppOptions::transparent` (false by default) a caller of `run_app` gets a
  window that is nonopaque with a clear background, and the surface paints none of its own background under the root,
  so what the app leaves unpainted shows what is behind the window. This is a custom Rust host's initial default;
  explicit main-window attributes and later window updates take precedence. Standard hosts leave this
  option false but can request transparency through their window configuration. A view's `behindWindow` material
  never changes window transparency. An embedded `AppView` does not change its host's `NSWindow`.

## How each area maps to AppKit

| Area | Module | AppKit |
|---|---|---|
| Text | `text.rs` | CoreText on the engine thread, `CTLine`s drawn into the view's content layer (`drawLayer:inContext:`); colors and decoration lines drawn per run from the drawn text's spans, so a layout is reused for texts that only differ in their colors; selectable text's range selection, desktop style: drag, double-click word, triple-click paragraph, Shift extends, Cmd+A / Cmd+C (the root's `selectAll:` / `copy:`), Escape clears; a secondary click opens the selection menu (`text::context_menu`): Copy, Select All and Look Up (`showDefinitionForAttributedString:atPoint:`), titled with AppKit's own `MenuCommands` strings through `NSBundle`, so they read as `NSTextView`'s in the app's language; the root is a Services requestor for plain text; context-menu plugins remain enabled, but automatic Services insertion has not been verified; Translate stays `NSTextView`'s, whose item comes from a private framework (the public translation UI is SwiftUI's `translationPresentation`); selectable views (`selectable_view.rs`, `ViewProps::selectable_view`): the same gestures across the texts of an area's subtree in document order, driving `nsh_core::selection`'s model (frames from the views' origins and container offsets, hit tests on the drawn `CTLine`s), each text highlighting its part as a single text's selection; the texts are listed again after each batch while something is selected; a drag past the edge of a scroll view around the area scrolls it on the display link (0.4 pt per pt past the edge per 60 Hz frame, at most 40), held still too, extending the selection each frame; `fontFamily` lists (`nsh_core::font_families`): the first family CoreText has is the font, the others it has its cascade list (`kCTFontCascadeListAttribute`), iOS's engine too |
| Decoration | `decor.rs`, `visual.rs` | The view's layer for one radius (circular or continuous), shape layers for differing radii and borders whose sides differ or are dashed / dotted; box and inset shadows, gradients, outlines, filters (iOS's `visual.rs`), `mixBlendMode` as the layer's compositing filter; a backdrop as a subview: an `NSVisualEffectView` with `macos={{ backdrop }}`'s material, blending and state or the blur's popover material, or glass with `glassTintColor`, with the background moved to a fill layer above it; `apply` caches what it set, so per-frame calls are cheap; a layer has one mask, so when the view's own layer carries the corner shape for differing radii, `clipPath` and `maskImage` mask that shape instead of the layer, and corners and effect apply together (`tests/native/mask_corners.rs`) |
| Images | `image.rs`, `blur.rs` | Loaded through the core's shared loader and decoded images (`docs/dev/images.md` "Loading and memory"): ImageIO thumbnails at the view's size bucket, in the process's image budget, downloaded with `NSURLSession` (the core loader's transport hook, so the system's proxies, authentication and ATS apply), leased by the views showing them; blur and color filters baked into variants in the same budget; `asset:/`, http(s), `file:`, `data:`; tint as a colored layer masked by the image; animated GIF / APNG / WebP as a keyframe animation of `contents` |
| Canvas | `canvas.rs` | The recorded drawing replayed with Core Graphics (iOS); drawings that clear or composite go into a transparency layer, so they only touch the canvas's own pixels |
| Scroll views | `scroll.rs` | Offsets of their own (deceleration, snap durations, the indicator's geometry and reveal distances are `nsh_core::scroll`'s, the other desktops'), shown by the container layer's `sublayerTransform` and committed to its bounds at rest (live bounds for editing, lifted input pads and zoom, as above); trackpad scrolls follow the system's phases (rubber banding while the fingers are down, as stiff as `NSScrollView`'s, past an edge the innermost view along the gesture whose content overflows or that pulls to refresh, or for a vertical gesture the outermost vertical view when none overflows, a spring back after, `NSScrollView`'s) and a flick glides as `NSScrollView`'s do once the system's momentum begins, at the fingers' speed as AppKit measures it and on AppKit's curve, not with the momentum's events (a glide into an edge of a view that bounces goes past it and springs back the same way; the momentum's end, which fingers touching the trackpad bring, or a mouse press anywhere stops it before picking, and a mouse press inside a scroll view also stops any running smooth-wheel glide or momentum snap in place without swallowing a click on a control), notched wheels move 10 points per line (or the view's `wheelLineHeight`; gliding on a `smoothWheel` view) and stay on their view for 200 ms; mouse drags never scroll (they are the app's: pans, responders, text selection); snapping and paging glide from where the fingers lift, at their speed as AppKit measures it; sticky cells; the indicator and refresh spinner in an overlay view that lets the mouse through (the root still lets the mouse drag the indicator as a scroll bar, only while it shows with overlay scrollers, its grab band no deeper than a third of a short strip, yielding invisible slop outside the drawn overlay bar when over a compact inner pressable control, and the indicator shows and is kept as on Linux); the indicator runs along the part of the view the scroll views and clips around it leave in sight (`NshView::visible_bounds`), so a horizontal scroll view taller than the vertical one it is in (an `Editor`'s lines) keeps its bar at the bottom of the viewport; a built-in bar (`StickyCell::pinned`) is shifted to that same visible part, and a parent that scrolls walks only the branches that hold a nested scroll view (`scroll_count`) and pins those bars again; the keyboard scrolls as on Linux; a field that gets the focus is scrolled into view; zoomable views (`maximumZoomScale` above `minimumZoomScale`) scroll both ways, zoom with trackpad pinches and Control + wheel around the pointer and with `zoomTo` (eased, as the web's), center content smaller than the viewport (`centerContent`) and show no indicator |
| Input | `input.rs`, `nsh_core::input` | The root's `hitTest:` takes every mouse event inside it, and NSH picks the view itself (transforms inverted, `overflow`, `pointerEvents`, hit slop, hidden screens, views animating out); a hosted view gets the event from AppKit only where NSH's picking lands on it, even below `pointerEvents: none` overlays (`native_at`): AppKit's own picking would give a web view the clicks on what NSH draws over it (a menu outside its parent's frame, transformed views) and on web views that are hidden, animating out or under `pointerEvents: none`. Touches for the responder system, `panActivation` gates, presses, long presses, pressed and hovered states, `onMouseEnter` / `onMouseLeave` / `onMouseMove`, cursors (`NSCursor`), native pans, trackpad pinch and rotation (Control + wheel pinches), the mouse's back button goes back; the decisions over plain data (a press's events, `panActivation` gates, hover changes, hit areas, wheel latching, auxiliary mouse clicks) are `nsh_core::input`'s, shared with the other desktop backends |
| Keyboard | `keyboard.rs`, `keymap.rs`, `input.rs` | One local monitor per surface (`addLocalMonitorForEventsMatchingMask:`) sees `KeyDown`, `KeyUp` and `FlagsChanged` before AppKit dispatches them: the app's keymap match first, then the focused custom view's raw event and its mounted capture rules, then the menus and the responder's defaults (see "Keyboard"); interest and capture follow the logical keyboard ancestry (`ViewProps::key_parent` for a portaled `Overlay`), not the native insert parent; the first responder's `keyDown:` / `keyUp:` / `flagsChanged:` report raw events too when AppKit or a host hands a key to a view directly (the same event is not reported twice); a left press focuses the innermost `focusable={true}` view |
| Text inputs | `text_input.rs` | `NSTextField` / `NSSecureTextField`, multiline `NSTextView` in an `NSScrollView` (it bounces only while its text overflows), hosted at the content box in a view that fills the input (`InputPad`: a click on the padding, or beside a field's line, goes to the editor at the nearest point; hidden while the input or its content box has no area, as in a `display: none` subtree, since it does not clip), borderless (the view draws the decoration); a field that is not edited and that AppKit sees as clipped away whole reports its bounds as its `visibleRect` (AppKit draws a field's text only while it has a visible part, and a scroll moves the content by its layer before its bounds commit: nsh#7123), with no cursor rectangle meanwhile; edit counts drop stale JS values; offsets are `NSString`'s UTF-16; a click outside a field that edits ends the editing (`input::down`: the root, or the `focusable` view clicked, takes the focus; a click that starts a text selection keeps the field), as `blur()` and Escape do; return does what `submitBehavior` says (see "Keyboard") |
| Navigation | `navigation.rs` | The decisions shared with the other desktops (`nsh_core::navigation`: the screens a stack shows and the user popped, transitions' timing, easing and offsets, what going back acts on); pages are child views, only the top one (and the one below during a transition) visible; NSH draws no header: a page's `header` (the app's view) is a child of the page that the core places at its top, as wide as the page, with the content below it and kept above it (the system header's items of iOS and Android stay hidden); each page has an opaque backdrop in the window's color under the app's content; a page the app removes leaves as an image (`renderInContext`), since the core empties it in the next batches, and so does a dialog; the rendering has no web page or video in it (other processes draw them), so their live views are lent to the image where they were, clipped to a rectangle (`native::lend`), and given back or let go when it is gone; a stack the app deletes lets go of its state at once (its pages, the image of a page leaving, a running transition, which stops where it ends without settling it or telling the app), and so do the pages deleted with their parent: the pages of a navigator taken away whole are never detached from it, and the mounter frees deleted views only once nothing holds them (a page deleted from a stack that stays is forgotten when the stack is reconciled, after it read the page's animation and `transitionShader`; any other deleted page at once: one deleted in a later batch than its stack, as a JS page is, whose node its own handlers hold until the cycle collection frees it after the stack's, or one the user popped); Escape (unless a field or a web view has the focus: in a window without `closeOnEscape`, an unused Escape then hands the keyboard to the root, unless the focus is in the newest dialog, which then goes back as below, as native dialogs close on the first Escape; with `closeOnEscape`, it still goes back or closes the window), Option+Left, Cmd+[ and the mouse's back button send `onBackPress` to the top page when the app listens and pop natively unless its `popOnBack` is false (a stack inside the newest dialog first, else that dialog gets the close attempt, `"cancel"`, and closes when `closeOnEscape`; without a dialog, the app's back listeners hear it before the stacks, and `Command::Back` goes on when none takes it); a focused page sees these keys first, and they reach the root only when it does not use them (WebKit sends unused keys up the responder chain) |
| Dialogs (`Dialog`) | `navigation.rs` | Children of the root above the app's views, at the size of the surface, sliding up or fading in: transparent layers with no look of their own, showing only the app's popup and backdrop (`presentation` is ignored) |
| Shaders | `shader.rs` | `Shader` frames as a sublayer's IOSurface (the GPU renders into it; a `CGImage` read back without Metal) under the children; effects and transitions draw their children through the shader from `renderInContext:` pictures of their container, masked while the frames show over it; a page's or a dialog's `transitionShader` as a layer over the stack or the root (`NavOverlay`); see [shaders.md](shaders.md) |
| GPU views | `gpu_view.rs` | `gpuView` frames rendered by the app's wgpu renderer on the surface's render thread (`nsh_engine::gpu::GpuViews`), each frame's IOSurface set as the contents of a sublayer under the children, shaped as a shader's fill by `decor.rs` (rounded and continuous corners), without a copy; a frame without a surface is read back as a `CGImage`; the display link's draw callback asks for frames only while a view wants one, and a view out of sight renders nothing until `Mounter::revisit` shows it; see [gpu-views.md](gpu-views.md) |
| Transitions | `transition.rs` | `LayoutAnimation`, style transitions and keyframes on frame callbacks (Linux's); curves, interpolation and timing are `nsh_core::transition`'s, and native animation values are written through `nsh_core::animation` (`animation.rs`), as on the other desktops |
| Alerts (`AlertDialog`) | `system.rs` | `NSAlert`, placed as open and save panels are (next row: `window::panel_window`): a sheet of the window the user is in while the user sees it, else (the hidden host, the app hidden, the window minimized or off every screen, a surface in no window) on its own, in front, an inactive app activated first. On its own an alert is app-modal (`runModal`, `system::run_alone`), one at a time, and the app's batches go on while it shows (`pitfalls.md`); the app stopping or its surface dropped takes its alerts away unanswered. NSAlert puts two buttons in a row, its first rightmost, and stacks more, its first on top but the Return button moved above all: up to two alert buttons are added in reverse with the cancel button last (they read in order, cancel leftmost) and the last regular one is the default; more, and action sheets' options, are added in order with the cancel button last and no default (iOS's order). Cancel is Escape; destructive buttons have `hasDestructiveAction`. An alert's `input` is an `NSTextField` accessory view. |
| Open and save panels (`FileDialog`, `Picker.pickFiles`, `Picker.pickImages`) | `file_requests.rs`, `picker.rs` | `NSOpenPanel` / `NSSavePanel` as a sheet of the window the user is in (`window::sheet_window`: the app's own titled window that has the keyboard, else the main window) while the user sees that window. A sheet of a window out of sight would stay out of sight with it: while the window is hidden (a tray app's main window, `defaultVisible: false`, or the app hidden), minimized or wholly off every screen (`NSWindow.screen` nil), the panel shows in a window of its own, and an inactive app is activated first as `focus()` activates it (`activateIgnoringOtherApps:`; never in the background, as `nsh test` runs it), since such a panel opens behind the front app's windows (`window::panel_window`, `panel_placement`). Alerts follow the same rule (previous row). The app stopping (another app loaded in the view, `stop()`) or its surface dropped closes its open panels (`panels.rs`: tracked by surface key, closed with `cancel:`; the completion handler that follows finds the panel untracked and does nothing), as it takes its alerts away. |
| Video | `native.rs` | AVFoundation (loaded at run time, as on iOS): an `AVPlayerLayer` in a view that lets the mouse through, or AVKit's `AVPlayerView` with `controls`; the player is made on a frame after the one that mounts the video, once the framework is in (`start_later`, see "First native views") |
| Web views | `native.rs` | `WKWebView` (WebKit loaded at run time, the configuration and the `WKWebView` each made on a frame after the mount: `start_later`, see "First native views"; iOS's bridge: `window.nsh.postMessage`, injected JS, the `webview` capability's navigation policy, every prop, event and command iOS has; the URL schemes the app serves, `url_scheme`, through `nsh-platform-apple`'s `web_scheme`, one `WKURLSchemeHandler` per web view set on its configuration before it is made, shared with iOS); a `file://` `src` loads with `loadFileURL`, reading the file's own folder and nothing above it (`file_read_scope`: `file://localhost/` is the same local path as `file:///`; none for another host, a file at the root or a path with a `.` or `..` segment, which load as plain requests), and the navigation policy lets that web view open any file in that folder or below it, so a local multi-page HTML document can link between its pages; any file URL outside it is refused (`navigation_allowed`); a web view is transparent by default (`drawsBackground = false`), a page without a background showing the view behind it; macOS's web view has no scroll view to turn off, so with `scrollable={false}` the root's `hitTest:` keeps wheel and trackpad scrolls from it (`passes_wheel`) and they scroll the app's scroll views around it (the page's own keys and scripts still scroll it; swipes between pages, `allowsBackForwardNavigationGestures`, are scrolls too) |
| Native components | `native.rs` | `AppView::register_component(name, factory)`; a `NativeComponent`'s `NSView` fills the node's view; `ComponentContext::emit` / `set_size` from any thread |
| Accessibility | `access.rs` | `NSAccessibility` setters on the views, called when a client first asks a view anything and as each change comes from then on (`access::settle`; writing them is most of what accessibility costs a mount): roles and subroles, labels, values, states, `testID` as the identifier; a scroll view is an `AXScrollArea` whose scroll bar on its axis (`access/scroll_bar.rs`, an `NSAccessibilityElement` made when a client first asks) has where it is scrolled to as its value, 0 to 1, and posts its value's changes as it scrolls; `accessible={true}` hides the children, `accessibilityElementsHidden` and `visibility: hidden` the view and its subtree (as in a browser), the view answering `accessibilityChildren` itself: a scroll view's and a page list's (`ViewProps::screen_order`) as they are on screen (`nsh_core::scroll::reading_order`, by the frame of the child each element is in), every other view's in tree order; live regions announced, and an alert (`role="alert"`) read whole as it appears and as its content changes, once the batch is in, but not one that takes the place of an alert the batch deletes with the same text (the app moved it); `AXShowMenu` (VoiceOver's VO-Shift-M) on a view that listens to `onContextMenu` raises it with no pointer (`input::accessibility_show_menu`), which is how the keyboard reaches context menus on a Mac (AppKit has no Shift+F10) |
| Environment | `system.rs` | Color scheme: the system's, whatever the app forces (the core resolves that, `system::dark` for what the backend draws): `NSApplication.effectiveAppearance`, observed, in the standalone runner (never its host window's: AppKit tells a deferred window that never showed only about 250 ms later), the `AppleInterfaceStyle` setting while the app forces an appearance and so the application's; for an embedded surface the embedding app's, else that of the view around the root (`NshContainerView`), which keeps the host window's (the root's appearance is set to the app's from launch, so hosted controls follow; the app's own windows and detached `PopupPanel` overlays follow it too, with popup panels falling back to their owner window's appearance under `"system"`; the standalone runner also sets the application's, which the UI AppKit draws itself follows, as the dimming behind a sheet, while an embedded surface leaves its host app's alone); locale and RTL from `NSLocale`, reduce motion and VoiceOver from `NSWorkspace` (live), the backing scale factor (again when the window moves to another screen: `pixelRatio()`), the OS version; whether the app is in use (`lifecycle()`: `background` while none of it shows, hidden or `NSApplication.occlusionState` without `visible` (its windows minimized or covered), `active` while it is the active app, else `inactive`; live, from `NSApplication`'s activation, hiding and occlusion notifications, the embedding app's for an embedded surface); the preferred languages (`localeSettings()`'s `languages`: `NSLocale.preferredLanguages`, read again with the other settings); the regional preferences (`localeSettings()`'s `hourCycle` and the like: the hours of `NSDateFormatter`'s `j` format, the short date format (`nsh_platform_apple::locale`: `AppleICUDateFormatStrings`' `1`, else `NSDateFormatter`'s short style), `NSCalendar.firstWeekday`, `NSLocale`'s measurement system and the `AppleTemperatureUnit` default, over `LocaleSettings::parse` of the locale's identifier; read again with the other settings); the time zone (`localeSettings()`'s `timeZone`: `NSTimeZone.systemTimeZone`'s name, live from `NSSystemTimeZoneDidChangeNotification`, Foundation's cached zone reset first); `platform.os` `"macos"`, idiom `desktop`, font scale 1, safe area and keyboard height 0; the wake count (`wakeCount()`: one more on every `NSWorkspaceDidWakeNotification`); the network (`network()`: the path monitor `nsh_platform_apple::network` shares with iOS, live) |
| Window chrome (`nsh/desktop`) | `chrome.rs` | The `title` attribute; a hidden title bar is `FullSizeContentView` with a transparent, untitled title bar (the traffic lights stay), its area (native frame geometry, including `contentLayoutRect` for a toolbar, and the zoom button's right edge + 8) reported as the environment's `title_bar`; in full screen with the menu bar kept above the window it keeps the bar's height and reports the controls' width only while AppKit reveals them (pointer at the top of the screen), so `TitleBar` slides its content aside and back, otherwise 0; a left press on a `windowDrag` view (or the hidden title bar's strip no view claims) waits for AppKit's own `mouseDragged:`, and the first past the slop goes to `performWindowDragWithEvent:`, so the window server moves the window in step with the pointer, with edge tiling, as GPUI's `start_window_move` does (never from a tracking loop: `pitfalls.md`); a release within the slop is a click, which reaches the app (including ancestor press handlers) only if its original view remains under the pointer and draggable; the next press or replacing the app cancels the pending press; a double click does what `AppleActionOnDoubleClick` says (zoom by default); `setBounds` merges the fields given with the window's frame and calls `setFrame:display:animate:` (`x`/`y` are the top left corner, down from the primary screen's top as on the other platforms: `appkit_frame` flips `y` at the height of `NSScreen.screens[0]`, whose bottom is the origin of Cocoa's screen coordinates on every display arrangement, and a `height` without a `y` keeps the top edge), the `level` attribute maps to an `NSWindowLevel` (`desktopIcon` is `kCGDesktopIconWindowLevel`, and it also makes the window stationary on every space, out of Mission Control and Cmd+`); `focus()` deminiaturizes, activates the app (`activateIgnoringOtherApps:`, as other toolkits' focus calls do: `activate()` only asks since macOS 14 and is turned down after a click on the app's tray icon; `show()` and a new window ask: `pitfalls.md`) and makes the window key; the application menu replaces the main menu (its first submenu is the app menu; the replaced one comes back with `null`, when the app stops (`AppView::stop`, or another app loading in its view) or when its view goes, but only while the app's own bar is the one shown: another view's `null` leaves it, and with several views the original comes back as the last bar shown comes down; `Chrome::remove_menu`), context menus are `popUpMenuPositioningItem:atLocation:inView:` from the main queue (they track the mouse in a loop of their own; one the app opens without a place opens where the root's last pointer event was (a move, or a press or release of any button: a right click's menu opens at that click), else at the cursor: the test agent's input leaves the cursor where it is); a menu item's `icon` (`MenuAction::icon`, `MenuItem::Submenu`'s, but not the bar's titles) goes through the images' pipeline (`image::load_menu_icon`, off the main thread, at the largest scale of the screens, since a menu opens on any of them) and arrives as `NSMenuItem.setImage` of an `NSImage` of up to 16pt, with `preferredImageVisibility` `.visible` (from macOS 27 AppKit hides items' images otherwise: `pitfalls.md`); an SVG is a template (`setTemplate`), which AppKit paints in the text's color (dark mode, selection, disabled), and a bitmap keeps its colors; a load is given up with its menu, a failed one warns and leaves the item as it is; role items send AppKit's standard actions down the responder chain and are not reported, the others target an `NshMenuTarget` that reports their tag; AppKit validates the items (roles are enabled and titled by the responder chain: `Undo Typing`, `Exit Full Screen`), a disabled item's action is one nothing answers; the menu bar has one tray item (`tray.rs`): the app that sets a tray takes it from the app that had it, and only the app that has it removes it, with its own removal or when it stops; with an app's bar height NSH attaches no toolbar (from macOS 26 a toolbar enlarges the window's corners: `pitfalls.md`) and centers the traffic lights itself (`TrafficLights`, per window, the main one and the app's own): the title bar's container (the close button's superview's superview) as tall as the bar at the window's top, the three buttons moved down to its middle with AppKit's `x` (or to the app's `controlsOffset` using saved AppKit spacing), the title bar view computing where it shows their hover marks again after each move and after giving them back (`updateTrackingAreas`, which AppKit calls only when that view resizes: `pitfalls.md`), placed again synchronously on `NSWindowDidResizeNotification` (after AppKit's `_updateButtonPositions` returns and before display, keeping every live-resize frame aligned) and coalesced onto the next main-queue turn from `NSViewFrameDidChangeNotification`s on the container, title bar view and buttons (since `_NSThemeWidget`'s `setFrameOrigin:ignoreRentry:` ignores re-entrant moves of the notifying button during layout: `pitfalls.md`), and given back their frames with the system's bar, in another window or when the window goes (a toolbar attached since keeps the container's height: the system bar's would end the container's hit-testing above the toolbar's items); in full screen (`follow_full_screen`, driven by the container's frame changes and `NSWindowDidMoveNotification` of the bar's window) the revealed bar's backdrop is hidden and its buttons are moved onto the app bar's center line; that window bounces about 8 pt as it slides in, cutting through buttons held still, so stand-in buttons (`standardWindowButton:forStyleMask:`, `StandIns`) in the app's window fade in with the reveal and the real ones show only once fully revealed and inside their window; `titleBar().height` is the app's height; a host's existing toolbar stays untouched and reports its obscured height, the title bar view's around the traffic lights and the toolbar (`contentLayoutRect` lags the frame during a resize: `pitfalls.md`), refreshed after deferred layout |
| Window state (`nsh/desktop`'s `WindowRef.state()`, `displays`, `setPlacement`) | `window_state.rs` | The window's move, resize, (de)miniaturize, full screen and screen notifications read its state again into the environment, which the engine holds back until a move stops; the displays are `NSScreen.screens`, in NSH's screen coordinates (the primary screen's top left, `y` down), sent before the app starts and again when the screens change, each with an id that stays from one launch to the next and its notch as a cutout (`NSScreen`'s auxiliary top areas and safe area); `setPlacement` restores the frame, then zooms or enters full screen; `hide()` (and a main window kept alive on close) takes a full screen window out of full screen first and orders it out once it is back on its desktop, so its space goes with it; AppKit ignores `toggleFullScreen:` while full screen animates, so a hide, `setMode` or `setPlacement` asked for then waits for the animation's end, and the last mode or placement asked for applies then (`FullScreenHide`) |
| Windows (`nsh/desktop`'s `<Window>`, `Window.open`, `WindowRef`) | `window.rs` | Every window renders from the surface's one engine. A window of the app's own is a dialog root the core sends `OpenWindow` for: it leaves the main window's modals and becomes the content of a window of its own, its size the root's, its input routed to the surface with that root as the one events are picked in, shown once its first frame is in (focused, when the app called `focus()` meanwhile: `Window.open(..).focus()`). Kinds pick the class: `normal` and `dialog` are `NshWindow`s (a dialog is a child window of its parent; a modal one holds its parent's input), `panel` an `NSPanel` with the small title bar, `popup` and `overlay` borderless panels (an overlay ignores the mouse; a `pointerEvents: "box-none"` window takes it only over its views, as the input's picking finds them with the root aside: `box_none.rs`; a host's window the app is embedded in is left as it is); a panel whose `activate` attribute is false (the default of `panel` and `overlay`, not of `popup`) is non-activating (`NonactivatingPanel`) and never activates the app. `SetAttributes` maps each attribute onto the window (style mask, content size limits and aspect ratio, level, collection behavior, `NSVisualEffectView` backdrops, sharing type, document edited, represented URL, tabbing), the same code for the main window; requests are intents (`setMode` zooms or enters full screen, `requestAttention` asks the app's Dock icon); one whose AppKit call resizes the window within it (a mode, a placement, an animated `setBounds`) applies on the main queue's next turn, after the batch that asked for it, and the requests asked for after it wait behind it, so they keep their order. Each window reports its state (moves and resizes once they settle) and its hidden title bar's area on its root; `SetContentSize` (`sizeToContent`) sizes the content area (clamped to `minSize`/`maxSize` and the window's level-appropriate screen area), keeping the top left corner unless a window that started inside its screen area would grow past the bottom edge, in which case it shifts upward within that area. Popups the core places in a window's root, and dialogs presented in a window (`ModalConfig.window`), show in that window (those of its first render, presented in the batch that opens it before it is a window, move to it when it opens): their sizing, focus, Escape and back follow the window the key is in, and so do the app's shortcuts, sheets (alerts, open and save panels) and context menus. The close, Escape and blur policies are held natively and answered on the main thread; the app hears of them afterwards (the main window's close press waits briefly for the app's turn). `windowControl` views act as the window's buttons (and read as them to VoiceOver), `windowResize` views resize the window by their edge. AppKit's Dock lists apps, not windows: `taskbar` is the Window menu and Cmd+`, `progress` the app's Dock tile (the last window that set one), and `requestAttention` bounces the app's icon |
| Overlays beyond the window (`Popover`, menus, a select's list, tooltips) | `popup.rs` | For every view, standalone or embedded, each root view (the surface's, a window of the app's own) is given the part of its window's screen that nothing of the system's covers at the window's level, in its coordinates (`set_root_overlay_area`; `overlay_area`: the visible frame, without the menu bar and the Dock, for a window up to their levels; to the screen's edges past the Dock above `kCGDockWindowLevel` and past the menu bar above `kCGMainMenuWindowLevel`, less the screen's safe area, since such a window is drawn over them itself) after each batch and as its window reports a move, resize or screen change (`window_state::report`); the core places its anchored overlays there and marks them `ViewProps::beyond_root`. Each such overlay's `NSView` moves into the content view (`PopupHost`, flipped, its bounds' origin the panel's place in the root view's coordinates, so the overlay's frame stays the core's) of a borderless, non-activating, clear and shadowless `NSPanel`, a child window of the root's window (it moves with it and has its level), covering the overlay's frame and its shadows' and outline's reach with 12 points of room, and in or out of screen captures as that window is (`capture`; AppKit does not leave a child window out with its parent); Core Animation draws the overlay there with its own `boxShadow`. The host is the panel's initial first responder and takes no focus, so AppKit focuses no view of the overlay as the panel is ordered in. Its logical parent stays the root view: picking checks the root's adopted overlays first (`input::pick`), `keyboard_surface` and `is_within` walk logical parents, and visibility treats the overlay as the top of what shows in the panel (`Views::parent`). A view of the overlay that takes the focus is its panel's first responder, and the panel the key window while its window has the keyboard (`popup::make_first_responder`), sharing its window's key state as AppKit's popover windows do (`_sharesParentKeyState`), so the window keeps its key appearance (title bar buttons colored) while a menu item has the focus. A view of the overlay that lets the focus go (`blur()`, a menu item the pointer leaves) leaves it in the panel, which stays the key window while the overlay shows (a panel that is not key draws its glass as an inactive window's) and hands its keys and the menus' actions to the root view (`input::release_focus`); a view focused before the overlay moves there keeps the focus, and a field being edited keeps its selection. The host hands the pointer's events to the root view's handlers, whose points come from the host (`popup::event_point`); hosted AppKit views of the overlay take their own presses. A tooltip that closes leaves its panel for the window's next one for a moment, so moving along a toolbar makes and orders out no window for each button. While a panel that takes the pointer shows, local and global event monitors let the pointer through it (`ignoresMouseEvents`) except over the overlay's frame (and always let it through when the overlay itself cannot target the pointer, such as a `Tooltip` with `pointerEvents: none`, whose tracking-area `mouseExited:` also does not forward to clear root hover); while any panel shows, a press elsewhere than the root view or its panels (the title bar, another window or app) is `press_beyond_root_of` that root. App deactivation (`NSApplicationDidResignActiveNotification`), window key resignation outside a window's own popup panels (`NSWindowDidResignKeyNotification`), and native window drags (`performWindowDragWithEvent:`) clear retained pointer ownership and hover so later commits (`content_moved` / `repick`) cannot re-hover stale coordinates. VoiceOver finds the overlay under the panel's window. Panels close as their overlay leaves, stops being beyond the root, or its window goes (`window::close_all`). |

| Clipboard | `system.rs` | `NSPasteboard` |
| Networking | `net.rs` | `NSURLSession` (the iOS backend's) |
| Dev | `dev.rs` | The dev server client on its own thread; a status line and the error overlay above the surface (opaque; code frames keep their lines and scroll sideways; a click that selects no text dismisses it, in an inactive window too; its Copy button copies the error); Cmd+R reloads the latest build |
| Performance monitor | `fps.rs`, `gpu.rs` | `--fps` / `AppOptions::fps` / `NSH_FPS=1` / `AppView::set_fps_monitor` / the app's `setFpsEnabled` (`Command::PerfMonitor`, through `Surface::perf_toggle`): a panel above the surface that takes the clicks on it and lets the rest of the mouse through (a click collapses it to a pill with the frame rate, colored by the frame budget, and expands it again; `AppView::set_fps_mode` / `setFpsMode` / `NSH_FPS=collapsed|hidden` set how it shows: `Command::PerfMonitorMode`, through `Surface::perf_mode`, kept in the view's `fps_mode` across hiding), redrawn twice a second from the surface's `nsh_engine::perf::PerfMonitor` (see below); GPU time from the IO registry (`accumulatedGPUTime` of the process' accelerator clients) |

Inline pressable text spans have native link elements (`access/text_spans.rs`),
interleaved with static text in UTF-16 document order. Their names omit hidden
runs and attachment placeholders; their bounds follow the current text layout
and layer transforms. A retained element resolves its logical span against the
current attributed text, so streaming and recoloring keep it usable; a removed
link cannot be activated. `AXPress` uses the current event listeners and modal
scope, as keyboard input does. Secondary clicks target the innermost inline
span listening to `onContextMenu`, preserving selection and surrounding listeners.
Clicking an input ends a drawn-text selection; programmatic focus keeps it. Headings and app-labelled text keep their name
and expose only link children. Selectable drawn text whose accessibility value
is its text, and its link elements, expose `AXSelectedTextRange` and
`AXSelectedText` through the same enclosing selection.

## First native views

The first web view, video or multi-line input of a process sets up system state the main thread pays for once:
the first `WKWebView` 123 ms (loading WebKit, its process pool and default website data store, the page), the first
video 21 ms (loading AVFoundation, the `AVPlayer`), the first `NSTextView` 11 ms (TextKit). Paid in the frame that
mounts the page, it would hold that frame, so it is paid elsewhere:

- A video's or web view's player or `WKWebView` is made a few frames after the frame that mounts it
  (`native::start_later`), one costly step per frame: its framework loaded with `dlopen` when it is not yet
  (`native::Framework`); for a web view its configuration, the `WKWebView`, the props sent before any command with the
  load held, then the load (`web_step`); for a video the player (`AVURLAsset`, `AVPlayerItem`, `AVPlayer`), then the
  props, which show it in its layer (`video_step`). The page shows at once and the view fills in a few frames later.
  Props and commands sent meanwhile (`play`, `seek`, a ref's `postMessage`, `reload`, requests) wait in order and are
  applied when it is made; events come as before, only later. The loads stay on the main thread: a `dlopen` of WebKit
  on a background queue was seen never to return, and every later `dlopen` waited behind it.
- An app whose capabilities declare `webview` (not one whose policy restricts nothing, as a Rust app's) has WebKit's
  process-wide state warmed at idle moments after it starts (`native::warm_web_later`), one step per moment: WebKit loaded and `WKWebView`'s class initialized, the default website data store, a
  process pool (which every web view's configuration then uses), the configuration's other parts, then one spare
  `WKWebView` with nothing loaded (`native::make_spare_web`). The first web view that can use it takes it instead of
  making one (`WebHost::adopt`): one without URL schemes of its own and not `incognito`, since a configuration's
  scheme handlers and data store are set before a web view is made; the message handler, scripts and preferences are
  set on the made view. Another spare is made at the next idle moment, one at a time. Making the spare starts
  WebKit's GPU process (about 8 MB); the web content and networking processes start with a web view's first load.
  Apps that never declare web views never load WebKit for it.
- A web view's first load launches its web content and networking processes, which the main thread prepares in the
  load call (tens of milliseconds for the first web view of a process): that call is a frame of its own, which waits
  while the surface moves (`Surface::moving`), at most half a second (`LOAD_WAIT`), so it does not land in the page's
  transition. It is not moved to idle moments: those processes (about 35 MB) would run in apps that never show a
  page.
- AppKit's text system is warmed once per process a while after the first input mounts (`text_input::warm_later`):
  one throwaway `NSTextView` in an `NSScrollView`, laid out. Not after the first batch: TextKit and the text input UI
  it loads stay resident (about 1.2 MB footprint, 8 MB RSS), which an app without inputs would pay for nothing.
- Idle moments (`surface::when_idle`) are when nothing on the surface moves (`Surface::moving`): no batch waits, no
  frame JS asked for, no animation of the graph or the platform (transitions, navigation, scroll glides, keyframes),
  no mouse button held; the per-frame steps of native views being made do not count
  (`Surface::add_background_callback`). A warm-up waits for one as long as it takes, and never runs once its
  surface is gone: on a surface that always animates it does not run, and the views it would warm are made in their
  own frames.

## Keyboard

Single-line fields center the native font's line in the input's content box. Their attributed placeholders use
the same natural line height as the field editor, including when `text-base` supplies a larger `lineHeight` for
layout. Multiline text views use the configured paragraph line height.

Inputs draw their text, the text being edited and their placeholders in the inherited `fontSmoothing`, as `Text`
does: under `antialiased`, without the font smoothing AppKit's text drawing otherwise applies. A masked input's dots
keep AppKit's smoothing while it is edited: AppKit edits it with a secure field editor of its own.

The shared single-line field editor starts left-aligned text at the idle cell's origin. On focus,
`text_input.rs` restores its clip origin after applying a pending selection, preserving a visible caret.
Styling and alignment share the active editor; selection notifications resolve it once for selection
and caret events, and skip native queries when neither event has a listener. Scrolling during editing
remains AppKit's; centered and right-aligned text keep their native origins.

A key goes to the window's first responder: a field's editor (the window's shared field editor, an `NSTextView`), a
multiline input's `NshTextView`, a hosted view, or the surface's root. Four steps decide it, in order:

1. the app's keymap (`keymap.rs`) matches it in the surface's one local key monitor (`keyboard.rs`), before AppKit
   dispatches anything, and consumes a binding (the dev host's Cmd+R is left to `dev.rs`'s monitor);
2. a focused custom view hears it as a raw `KeyDown` / `KeyUp` (`keyboard.rs`), and the capture rules mounted on it and
   its enabled ancestors (`capture_keys`) decide whether the platform keeps it;
3. menus' key equivalents (`app.rs`: Cmd+Q / H / Opt+Cmd+H, the Edit menu's Z / Shift+Z / X / C / V / A, Cmd+M,
   Ctrl+Cmd+F, Cmd+W) run, matched by AppKit on any layout;
4. the responder's own defaults (Tab's traversal, Return and Space pressing, scrolling, going back) run.

A captured key stops after step 2: no menu item and no default follows. A key that only has a listener is reported and
goes on to the menus and defaults. Fields, hosted views, menus and OS-reserved shortcuts own their keys, as before.
`default_prevented` is the monitor's decision for that transition; the listener runs on the app's frame afterwards,
so it reports the decision and cannot veto it (or stop the beep a key with no responder makes).

### Raw keys and capture

`keyboard.rs` installs one local monitor per surface for `KeyDown`, `KeyUp` and `FlagsChanged`. It sees a key before
AppKit dispatches it, which is what puts keymap bindings, then the raw notification and capture, ahead of menu key
equivalents and the responder's defaults. The monitor finds the focused view through the event's window and its first
responder: an NSH view that is a focus stop (`ViewProps::focus_stop`). An unfocused window starts at its logical
content root. A native field editor, a hosted view, a window under a modal and another surface's views own their keys.

Interest and capture walk the logical keyboard ancestry, not the native view tree. An `Overlay` is moved under a root
view's host natively (`Core::sync_overlays` inserts it there) while its logical parent stays the view that contains it,
so the core marks the moved view's logical parent in `ViewProps::key_parent`: an internal routing field, not an
app-settable TS or Rust prop. The walk resolves that id through the surface's mounted views (`keyboard::key_ancestor`),
so a rule on the logical ancestor applies to the focused view inside the portal and a sibling portal's rule does not.
Native focus, hit testing, layout and Tab keep the native parent; an override that does not resolve ends the walk
rather than falling back to the host, which is not a logical ancestor. The engine still receives one event, at the
focused view, and bubbles it along the logical ancestry.

The event's values are the source's, never invented:

| `KeyEvent` field | AppKit source |
|---|---|
| `key` | virtual key code for named keys, in DOM spellings (`Enter`, `Tab`, `Backspace`, `Escape`, `Delete`, `Help`, `Home`, `End`, `PageUp`, `PageDown`, `ArrowLeft`…`ArrowDown`, `F1`…`F20`, `Shift`, `Control`, `Alt`, `Meta`, `CapsLock`, `Fn`); space is `" "`; otherwise the characters the key types with the modifiers held (`NSEvent.characters`), case and layout kept (`A` for Shift+A, `å` for Option+A), `"Unidentified"` when it types none |
| `code` | AppKit's virtual key code mapped to the DOM `KeyboardEvent.code` of the key's physical place (`KeyA` for code `0`, `ArrowLeft`, `NumpadEnter`, `Numpad1`, `ShiftLeft`/`ShiftRight`, `ControlLeft`/`ControlRight`, …), so it does not change with the layout's character; `""` for a virtual key code with no DOM code |
| `modifiers` | `modifierFlags`: Control, Option (`alt`), Shift, Command (`cmd`), after the transition |
| `repeat` | `isARepeat`, on a press |
| `default_prevented` | the mounted capture rule's decision for this transition (below) |
| `timestamp` | `NSEvent.timestamp` in milliseconds (`input::event_time`, time since startup), the clock of the mouse's touches; a modifier key's `flagsChanged` event too |

The capture rules are read from the mounted `ViewProps` of the focused view and its ancestors when the key arrives;
nothing waits for JS and no per-key string is parsed on the platform. `KeyCapture::All` takes every key, modifier keys
included. `KeyCapture::Keys` matches the key and its exact modifiers through the existing shortcut vocabulary
(`keymap::keystroke`: virtual key codes for named and function keys, the layout's character for the others, the US
layout's only where the layout types no ASCII), so a rule written as `shift+a` captures Shift+A whatever the case
`KeyEvent::key` reports. A disabled view captures nothing and a view no longer on the focused view's ancestry captures
nothing; a rule mounted on an ancestor applies to a focused descendant. A captured key still reaches the focused view
and, through the engine, its enabled listening ancestors; the native default does not run. One event per transition is
sent to the focused view; the engine bubbles `KeyDown` and `KeyUp` to the ancestors, so the platform never sends to each
of them. Built with `dev`, Cmd+R is never captured: as the keymap leaves it, the raw keys let the dev host's reload
monitor have it.

Modifier keys do not produce `keyDown`/`keyUp`: AppKit sends `flagsChanged` with the modifier's virtual key code and the
flags after the transition. Each change is reported as a named `KeyDown`/`KeyUp` (`Shift`, `Control`, `Alt`, `Meta`,
`CapsLock`, `Fn`), with the side's code (`ShiftLeft`, `ShiftRight`, …) and the same capture decision. `keyboard.rs`
keeps the modifier codes held, so releasing one Shift while the other is held reports that release, and a press is
never reported twice. Caps Lock toggles rather than
holding: each `flagsChanged` that changes its flag is its press, one that does not is its release. A modifier transition
without its own flag is a release even when its press was never tracked (after losing the app's focus, or a press made
in another app); a press always carries its flag, so a reported key-down never says the modifier is off. A focus move
between the surface's own windows keeps the tracked modifiers (AppKit still reports their releases to the new first
responder). A `flagsChanged` in a window the surface does not own (another `AppView`, a host window, a panel) reports
nothing but still drops the codes its flags no longer hold and re-reads Caps Lock's state, since the keyboard is global; losing the app's focus
(`NSApplicationDidResignActive`) drops them all. No release is made up for either. A release AppKit delivers is
reported on whichever focused view has it by then. Keys pressed before the app launched, or released while another
app was in front, have no transition to report.

A press on a view the app made `focusable={true}` moves the keyboard focus there (innermost such view under the point,
as the other desktops' widgets do on a press); a field that edits gives it up, as any click outside it makes it do. `focus()`
and `blur()` on a view's ref, Tab / Shift+Tab and accessibility focus take the existing paths (`input::focus_control`,
`text_input::tab`). A focused custom view's `resignFirstResponder` reports `onBlur` and clears the `focus:` state as
before.

What a custom view hears is a preview of the hardware, not input method text: IME composition stays `text_input.rs`'s,
and its marked text and commits are not raw key events. A dead key reports what AppKit's `characters` says before the
composition (`Unidentified` when it says nothing). Menus, fields, hosted views and OS-reserved shortcuts keep their
own keys: a capture rule can take a key before an app menu item's key equivalent (the menu's action then does not run),
while an app keymap binding is matched first and a shortcut the system reserves is never delivered. Events a host app
delivers by calling `-[NSResponder keyDown:]` directly (outside `-[NSApplication sendEvent:]`) still notify through the
same responder override; events posted through the application's queue also run the monitor, and are not reported twice.
AppKit does not call local monitors while a native menu, an open or save panel or a window drag owns the events, so keys
pressed there are not raw events; a modifier released in such a loop is reconciled from the flags on the next event
that carries them.

The paths below keep their existing behavior:

- **In a field** (`text_input.rs`), AppKit's key bindings edit: Option / Cmd + arrows, their Shift variants,
  Option+Delete, Cmd+Delete, Ctrl+A / E / K, undo and the Edit menu's commands (a secure field refuses Copy and
  Cut). Changes pass `Ctx::should_change` (one `onKeyPress` per insertion or deletion, `maxLength` clipping, line
  breaks of a single line become spaces: its cell is not in single-line mode, which would replace them in a second
  edit). The delegates' `doCommandBySelector:` (`Ctx::command`) takes return (`insertNewline:`, as
  `InputConfig::submit()` says; Shift+Return breaks the line of a multiline input that submits, and a return with
  marked text only commits the composition), Option+Return and Ctrl+Return (a `\n` in a multiline input, nothing in
  a single line; `insertLineBreak:` alone would insert U+2028), Option+Tab (a tab character in a multiline input
  only), Tab / Shift+Tab / Ctrl+Tab (`tab`: the next field or pressable view on screen within the newest dialog, skipping the clip view
  of a text view, which hands the focus back to it) and Escape (cancels IME composition, else goes back in the newest dialog the field is in or closes a `closeOnEscape` window, else leaves the field). Keys a field uses never reach the
  root, so Option+Left moves the caret and Cmd+[ does nothing there.
- **Input method compositions** (`text_input.rs` `Ctx::composition_changed`): the editing view's marked text is
  followed after each change, selection change and unmark, and reported as `onCompositionChange` (as it starts and
  changes, and as it ends, after the `onChange` of the committed text). Leaving the field commits it, as a browser's
  blur does: as the editor resigns (a text view's `resignFirstResponder`, a field's `textShouldEndEditing:`), the input
  method's session is dropped (`discardMarkedText`) and the marked text inserted as its commit would be
  (`commit_marked`), so the change comes before the end. A value
  from JS that arrives during a composition is held and applied when the composition ends, if JS has seen every edit
  by then, so the input method's session continues undisturbed. `maxLength` limits what a composition commits, not
  what it composes, as in a browser: AppKit asks `should_change` about each change of the marked text, and the
  editors' `setMarkedText:selectedRange:replacementRange:` marks the input meanwhile (`InputState::marking`), which
  `should_change` does not clip (clipping it inserted the composition's first letters as text and ended it: pinyin
  typed past the room left became the text). What it commits is clipped: `insertText:replacementRange:`,
  `commit_marked` on blur, and `unmarkText` (a return during a composition), which AppKit performs as removing the
  marked text and inserting it again unmarked.
- **At the root** (`view.rs` `keyDown:` → `input::key`): the selected text's Cmd+A / Cmd+C / Escape (`text.rs`;
  also the root's `selectAll:` / `copy:` for the menu), Shift with the arrows, Home and End extending a selectable
  view's selection (`text::extend_key` → `selectable_view::extend_by_key`, `NSTextView`'s `…AndModifySelection:`
  bindings; `scroll::reveal_rect` brings the focus's caret into view), going back (`navigation::key_pressed`: Escape, Option+Left,
  Cmd+[), Tab / Shift+Tab into fields and pressable views, and scrolling the scroll view around the focused view or under the mouse:
  arrows by a line, Page Up / Down, Option+Up / Down and Space / Shift+Space by a page, Home / End and Cmd+Up / Down
  to the edges. The mouse's back button goes back from `input::event`.
- **The app's shortcuts** (`nsh`'s `keymap`, `keymap.rs`): the surface's key monitor (`keyboard.rs`) matches every key
  of its window against the mounted table (`Keymap::find`) before AppKit dispatches it, so they
  come before raw keys and capture rules, menus' key equivalents, the field editor's key bindings and the root's keys
  (Escape going back, Tab, scrolling); a match is consumed and reported as the root's `KeyCommand`. Quit, Hide, Hide
  Others, Minimize and Full Screen cannot be bound (`Keystroke::reserved`), so the app menu keeps them; Cmd+W, the
  Edit menu's keys give way to a binding; built with `dev`, Cmd+R is never matched
  (`Keystroke::reloads`), so the dev host's reload monitor gets it. An auto-repeat (`isARepeat`) of a binding without
  `repeat` is consumed silently. A surface takes the key while the
  window's first responder is inside its root (a field or hosted view there counts as editing: `when`), or is the
  window itself. The key is read as `Keystroke`: virtual key codes for named and function keys, else the character
  without modifiers (`charactersByApplyingModifiers:` with none when Shift is held, so Shift+/ is `shift+/`), the US
  layout's (`input::us_key`) when that is not ASCII. The monitor lives as long as the surface: an empty table costs a
  map lookup per key, and the app stopping removes it.
  While the first responder has marked text, the input method keeps its keys before shortcut matching,
  including `when: "always"` bindings. This follows `NSTextInputClient` conformance for hosted inputs as well as
  AppKit text views; shortcuts resume once the client no longer has marked text.
  A secure text field with the focus (an `NSSecureTextField`, or the field editor it edits with: a `secureTextEntry`
  input's, or one a native component hosts) keeps the keys that type a character, Backspace and Delete (no Command or Control held) before
  shortcut matching, `when: "always"` and pass-through bindings too, so a password's characters never reach JS
  (`keymap::types_secret`, nsh#6800); its Command and Control shortcuts and the keys that type nothing keep their bindings.
- Shortcuts NSH matches itself (Cmd+A / C / [ / R) read `input::shortcut_key`: the character without modifiers, or on
  a layout that types none in ASCII the US layout's key, as menus do.

`onKeyPress` reports what React Native's does: the inserted text (`"Enter"` for a line break), `"Backspace"` for a
deletion (in an empty input too), and `"Escape"`; Tab and navigation keys are not reported.

## Measuring: the performance monitor

`nsh-macos-host --fps` (`nsh run --target macos --fps`) shows `fps.rs`'s HUD (rows: `website/docs/macos.md`). What
it reads is `nsh_engine::perf` (`docs/dev/performance.md`):

- The surface measures (`Surface::measure`, `drain`, `frame`) only while a monitor is installed; then the display
  link runs on every refresh, and each refresh closes a frame: the main-thread time since the previous one (batches
  with Core Animation's commit, which is where content layers draw; ticks; wheel, drag and key handling).
  Refreshes in which nothing changed are not frames. While the link is stopped (the screen locked), only the frames
  deadlines run (`Surface::keep_deadline`) are measured.
- Batches carry when the sink got them (only while measuring), for `HOP`.
- The engine records its commits (`EngineControl::set_perf_monitor`).

For checking a change: run a release host with `--fps --trace` (`nsh run --release --target macos --fps --trace`) and
scroll it; the host logs the readings once a second (`nsh::fps fps …`, milliseconds as mean/p50/p95/max: `tick` the
delivered refresh gaps, `frame-gap` the gaps between shown frames, `main` the main-thread time per frame). A frame
rate of 120 does not mean a smooth scroll: check how far each frame moves (fling a few times, as event and display
phases differ from gesture to gesture). For where the time goes, `sample <pid> 5` the host (Instruments' Time Profiler: `xctrace
record --template 'Time Profiler' --attach <pid>`).


## Checking a change: `nsh test --target macos`

The development host takes the steps of `nsh/test` tests (`docs/dev/tooling.md`, "On a real platform"): `agent.rs`
implements `nsh_testing::agent::Native` on the main queue (`exec_sync`). For `app.layout` inside a scroll view,
`layout_bounds` includes the native scroll offset and leaves out layer transforms. Pointer targeting includes
those transforms in `bounds`. A view's bounds are its `NSView`'s frame in
window coordinates, turned into points from the content's top left; a press is a mouse move, down and up posted to the
application's queue (`synth.rs`), so it takes the path real ones take (and becomes `NSApp.currentEvent`).
The exception is a press into a web view while the app is inactive (see below).
A scroll is a trackpad gesture (began, changed
events 16 ms apart of at most 20 points, ended), handed to the window, and the root's `hitTest:` sees it as the
current event (it keeps it from pages with `scrollable={false}`); typing posts key events through the application,
as real keys, so key monitors see them; back is Escape, twice when a text field is focused in a window without
`closeOnEscape` (where the first only leaves it); a dialog's answer presses the `NSAlert`'s button with that title or closes it without one (ends the sheet, or stops
the modal loop of an alert shown on its own), and posts an event after either for an alert on its own, whose loop ends
only at the next event. Pointer input goes to the window
the agent targets (the main one or a window of the app's own), keys to the window that has the keyboard (an app run in
the background never activates, so AppKit makes none of its windows key: the window that would be, the one last
shown, focused or pressed (a press in an overlay's panel counts for its window), is the focused one in its state and gets the keys), a view's bounds are in its own window's content, a window's state is read
from it as it would be reported, pressing a window's close button clicks its standard close button, so the
window's close policy answers it; `app.screenshot` is of the window the app shows (the targeted window, else the key
one, as for a viewport: the invisible host never shows) and `app.window(id).screenshot` of that window, each its
content, and a window not on screen has no picture (the step fails), a viewport's size is
the content size, the window then moved only as far as it takes to stay within its display's visible frame (a larger
one keeps its top left corner in it; grown from that corner it could reach past the edge, where a screenshot shows
nothing), and dark mode is the
system's as the app sees it (`system::simulate_system_scheme`): every window follows it unless the app forces an appearance. `dev.rs`'s `Tester` attaches
the agent's model to the surface when the server says it runs a test session, before the first bundle. A step ends
once the app is quiet and no native animation runs (`Surface::animating`: the animation graph, the platform's own
motion on the display link, batches waiting for a frame); a scroll indicator fading out after a scroll does not count
(`Surface::cosmetic_frame`), so a key that scrolls the page (an arrow on a view that binds none) costs the scroll's
200 ms rather than the indicator's second.

```sh
./target/debug/nsh test examples/gallery --target macos
echo 'await app.screenshot("/tmp/a.png"); await app.press("label:Navigation"); await app.screenshot("/tmp/b.png")' \
  | ./target/debug/nsh test examples/gallery/App.tsx --target macos   # steps from stdin
```

A screenshot is the window as the window server composited it (`synth.rs` `composited`:
`CGWindowListCreateImageFromArray` of the window, its sheets and its child windows, clipped to the content view, at
the backing scale), so it shows what the screen shows: backdrop blur and glass, 3D transforms, Core Image filters,
`maskedCorners`, every box shadow, sheets, `AVPlayerLayer` and web views. An app may take pictures of its own windows
without the Screen Recording permission (checked on macOS 27 with the permission denied), and the picture is of the
window's own surface, so other windows over it do not matter. The function is deprecated and missing from the SDK's
headers since macOS 15 but still exported, so it is looked up at run time. Before the picture, the agent flushes Core
Animation and waits 50 ms (`agent.rs` `PRESENT`): taken at once, the picture was of the frame before the last commit.
In-process rendering cannot do this: `CARenderer` renders a layer tree only in a context of its own, and given the
window's tree (or a keyed-archive copy of it) it rendered and left the window's content blank on screen.

Where the window server gives no picture of a window on screen (the function is missing, or the picture is all black
or clear), the screenshot falls back to drawing the window's content in process (`drawn`: `cacheDisplayInRect:`),
with a warning in the test's output, since that picture differs from the screen (below). The window's sheets and
visible child windows (popups: overlays, menus, tooltips, select lists, dialogs) are drawn the same way and put over
it back to front at their place in the window, as the composited picture has them (cut at the window's content).
Only their content views are drawn: a dialog's title bar is missing, and an open or save panel (drawn out of process
by a view service) shows empty.
`cacheDisplayInRect:`
draws sublayers in their order and ignores `zPosition`, so the fallback first orders every layer's sublayers by
`zPosition` (as Core Animation composites them; the window does not change): without that, a decoration added before a layer it sits above (a border's stroke before
a finish's gradient) looked covered. That rendering is not Core Animation's own: it ignores `maskedCorners`, cuts
masks at their layer's bounds, ignores `shadowPath` and Core Image filters, flattens 3D transforms (perspective,
`rotateX`, `rotateY`), and does not show backdrop blur or `AVPlayerLayer` content (`WKWebView` pages show:
WebKit draws them for `cacheDisplayInRect:`, as of macOS 27). `decor.rs` avoids the first three (shape layers for
differing corners, masked holders for box shadows), so the fallback matches the window closely, except that spread
rings of box shadows are missing from it, and so are outer box shadows under an opaque background (unmasked
`shadowPath` casters, `visual.rs`). The composited picture also differs from the fallback in two ways a test may
see: the window's rounded bottom corners are clear, and a sheet dims the window under it, as on screen.

`brightness()` below 1 on an opaque background is a black sublayer veil, which in-process rendering draws, so the
screenshot fallback, shader input pictures and page-transition pictures show the dimming. Otherwise it is the Core
Image color matrix: above 1, and below 1 where the view's background is transparent or partly transparent, where a
veil would darken empty areas that CSS keeps clear. Core Animation runs layer filters in Core Image's linear working
space, so the matrix sits between `CILinearToSRGBToneCurve` and `CISRGBToneCurveToLinear` and scales sRGB-encoded
values, as CSS does (on a window, 50% grey at 2 drew 176 without them and 255 with them). Those pictures ignore the filter, so a view drawn with it is
shown without the change in them; only the window server's composited screenshot shows it.

**Headless.** `--headless` (`AppOptions::headless`, `nsh_platform_apple::headless`) keeps everything the process shows
off the screen. It replaces `NSWindow`'s ordering and level methods for the process, so a window of any class (the
app's, an alert's, a menu's, an open panel's) keeps its level relative to the others but below the desktop picture's,
and reports itself visible in `occlusionState`. The window server composites such a window as a shown one, so the
display link, animations, `WKWebView` and `app.screenshot()` work at full rate; a window ordered out, off every screen or
transparent would lose one of them. Status items are made invisible (`tray.rs`) and notifications passive and silent.
Full screen is a space of the system's that the user's screen would switch to, so a
headless window fills its screen instead, with AppKit's notifications and style, and returns to its frame.
It implies `--background`. Code that asks for a window's level by number uses `headless::shown_level`, which gives the
level the window would have on the screen. Check a change with a window list taken while the app runs
(`CGWindowListCopyWindowInfo`): no window of the host may have a layer at or above `kCGDesktopWindowLevel`.

Tests run while the screen is locked (an agent can run them while the user is away), as they run unlocked: nothing
the agent does goes through the window server's input or screen capture. Input is posted to the
app's own event queue or handed to its window, keys go to the window whether or not it is key (`synth::key_event`),
screenshots are still the window server's pictures of the test's windows (checked on macOS 27 with the screen
locked), and frames the display link no longer gives come from the surface's deadline timer, which a test's app runs as it would on screen (`Surface::keep_deadline`). The agent finds a locked screen, or a
session that is not the console's, with `CGSessionCopyCurrentDictionary` (`system::screen_locked`): with
`--foreground` it does not wait for the app's activation then (the system never gives it), and the app's
`lifecycle()` does not turn `background` because the lock covers its windows. A web view's
page stays visible too when the lock or another window covers the test's (`native.rs` `show_covered_in_tests` turns off
WebKit's own occlusion detection): WebKit would report it hidden, stop its frames and, about two seconds after it
loaded, drop its picture, so screenshots showed it blank (`tests/host/WebCovered.test.tsx`). A left button press into a web view
while the app is not active (`--background`, the default, or a locked screen) goes to the `WKWebView` directly,
with its drags and release (`agent::mouse`): AppKit gives an inactive window's first click only to a view that
accepts the first mouse, which WebKit's does not for a click. The agent looks for that web view in the window
the press targets. Over an overlay, the point belongs to the panel, so a web view behind the panel cannot take
the press. The agent's mouse is the test window's only one: the
root takes no pointer events but the agent's (`synth::from_agent`, by type and timestamp, which survive the copy
AppKit makes of a posted event), so the user's mouse, and the enters and exits AppKit derives from where it really
is, never change what a test hovers, locked or not, and the user may go on using it while tests run. Nor do the
user's presses, in another app or elsewhere in this one, close a test's overlays (`popup.rs`). Lock the screen with `pmset displaysleepnow` (with a
password required right after sleep) to run tests that way.

## Not implemented, or different

- **Blend modes** are the layer's `compositingFilter`
  (`multiplyBlendMode` … `plusD` / `plusL`), set on the view's own layer — its content, fill and clipped-child layers
  are its sublayers — and cleared for `normal`; a change never moves it between layers (`visual.rs`).
- **Backdrops.** `macos={{ backdrop: { material, blending, state } }}` puts an `NSVisualEffectView` below the view with
  that AppKit material, blending and state (AppKit's own roles: titlebar … underPageBackground; defaults popover,
  withinWindow, active), whether or not a `backdropFilter` blur is set. Without it, `glassEffect` puts an
  `NSGlassEffectView` there on macOS 26 and later (looked up at run time, `setStyle:` regular / clear,
  `setCornerRadius:` the shared radius, `glassTintColor` as its `tintColor` where the class has the setter, and `glassEffect`'s `interactive` as its `effectIsInteractive` via `setEffectIsInteractive:` on macOS 27 and later); before,
  the `backdropFilter: blur()` blur stands in (an `NSVisualEffectView` with the popover material and withinWindow
  blending, whose radius AppKit picks, or a radius-exact `PlainBlur` under a mask), and glass alone draws
  nothing. When `ViewState::clips()` is true, or when supported interactive glass (`"regular interactive"` on macOS 27+) is active, AppKit's glass `contentView` holds NSH's painting and subviews, including any
  scrolling or clipping container, and clips them to the glass shape regardless of `overflow`. Interactive glass with
  uniform corners can swell beyond its resting frame. The host still clips oversized glass during layout animations
  and keeps its shape mask for asymmetric corners.
  For static clipped glass, the host's hit test passes through empty glass and accepts mounted descendants; for active interactive glass, `root_hit` (and `PopupHost::hit`) returns the glass `contentView` container for primary mouse hits (both children and padding, leaving scrolls and gestures on the root) so AppKit drives the native press swell and pointer highlight while the container forwards pointer events once to the enclosing root or popup host. Non-interactive overflow-visible glass keeps its content
  above the effect as siblings so descendants can paint beyond its rounded shape; dropping `interactive` or switching materials restores the original hierarchy. A material
  blending `behindWindow` shows what is behind the window only where the window is nonopaque:
  `AppOptions::transparent`, explicit window attributes, or an embedding app's own nonopaque window. The view's
  blending never makes a window transparent. The test agent's composited screenshots show these effects;
  in-process fallback screenshots (`renderInContext:` and `cacheDisplayInRect:`) do not.
- **Inputs**: content types / autofill, keyboard types, autocapitalization; input accessory views are never shown
  (there is no software keyboard); `keyboardShouldPersistTaps` is ignored.
- **No desktop equivalent**: the status bar, haptics; the safe area and keyboard height are 0.
- **Signing**: the development host is signed ad hoc unless given a signing identity. `nsh package --target macos`
  signs only with `--sign`, as `--target ios` does: without it the `.app` is left unsigned for a pipeline that signs
  it elsewhere (its entitlements written next to it), and no update archive is made, since an installed app would
  update itself to a bundle macOS does not trust. `--sign -` signs the package ad hoc. Both commands take the same
  `--sign`, which keeps the app's signature, and so its keychain access, the same across rebuilds. To distribute an
  app, sign it with a Developer ID and notarize it.
- **Hover marks of moved traffic lights**: AppKit's window frame view (`NSThemeFrame`) keeps a hover area of its own
  for the window's buttons where AppKit lays them out, and only a private method moves it. With buttons moved by a
  `titleBar.controlsOffset` (with or without a `height`), the pointer at AppKit's place shows their × – + marks, and
  a pointer crossing that place on its way onto them can leave them without (straight down from the bar's top onto
  buttons at (19, 19)); coming from the window's content, the marks show (`pitfalls.md`).

## Standalone shutdown

`run_app` owns the standalone window and engine, while its caller owns process
termination. Closing the window (including a minimized window) stops the engine
and stops the AppKit event loop. Quit follows the same path through
`applicationShouldTerminate:`: the delegate cancels AppKit's process exit and
returns control through `run_app` instead. The helper posts an application-defined
event after `stop:` so a dispatch-driven close wakes the event loop.

This lets a Rust host perform final cleanup or execute an installed update after
`run_app` returns. Embedded `AppView` instances continue to use their host's
delegate and event loop. This change still needs native close, minimized-close,
Command-Q, a test's quit, process-exit status and restart validation. No tests
were run for this change at the user's request.

AppKit answers the quit Apple event of a cancelled exit with `userCanceledErr`
(-128). A logout, restart or shutdown stops at that answer, and a script's
`quit app` fails with it. When the app quits, `answer_quit_event` therefore
suspends and resumes the event before the delegate returns, which sends the
reply without an error. `tests/native/quit_answer.rs` checks the answers.

Apps can opt additional exit sources into their existing quit request listener
with `Application.setQuitRequestOptions` (Rust: `set_quit_request_options` and
`desktop::QuitRequestOptions`). Both `system` and `mainWindowClose` default to
false. `app.rs` keeps one pending confirmation for the standalone runner. A
system quit returns `NSTerminateLater`; `Application.cancelQuitRequest()` replies
false and keeps the engine and window alive. `Application.quit()` stops the
engine, including its bounded quit cleanup and storage writes, then replies true.
AppKit owns process termination for that approved system request, so hosts put
cleanup in `on_app_quit` rather than after `run_app`, and an update waiting for
the quit is installed from `applicationWillTerminate:`. Unanswered system requests
are cancelled after 110 seconds, before AppKit's two-minute logout timeout.
Removing the last listener or changing the options also cancels a pending request.
`Surface::stop` cancels the outgoing engine's confirmation and restores the
default policy, so a replacement engine starts with its own quit listener.
Deferred listener-removal cancellation checks the request serial, so it cannot
cancel a later confirmation from a replacement listener on the same surface.

`mainWindowClose` is legacy in window model v2: there is no user-closable main
window, so the option is still parsed but no close press routes through it.
App windows close as ordinary windows; the last-window policy and
`Application.quit()` own quitting. The old path (a main-window close routed to
the confirmation only when its close policy permits closing and it would end
the runner; a `closeOnPress: false` guard using `closePress`; a retained window
hiding while a confirmation is pending) remains in the backend for the hidden
surface and is 待平台验证. The native test's `quit_requests` cases exercise these
paths in child processes and have not been migrated to v2.
Run `NSH_QUIT_CHECK_ONLY=1 cargo test -p nsh-platform-macos --test native --features dev -- --ignored`
in a desktop session. The system cases send a quit Apple event with `keyAEQuitReason`
to the child process itself, without ending the user's session. The reload cases
replace the engine through a local development server, then check that the new
listener receives Quit and the options have returned to their defaults.
The listener replacement cases arrange overlapping main-queue callbacks and
check that repeated closes still share the new confirmation. Add
`NSH_QUIT_TIMEOUT_CHECK=1` to include the slow timeout case: it checks that a
close joins the pending request before 110 seconds and a system request can be
retried after the timeout, with the window still alive.

### Retained standalone session design

A standalone host chooses its close policy through
`AppOptions::keep_alive_on_close` (default false). With retention enabled, the
close delegate orders out the existing window and declines its destruction.
`RUNNING` continues owning the same window, AppView and engine. Dock reopen
orders that window front; it creates neither another engine nor another session.

Explicit application Quit and `quit_app()` always take the stop-and-return
path, including while the window is hidden. `quit_app()` dispatches to the main
thread and only affects the standalone runner; an embedded host retains its own
application lifecycle. `WindowRef::close()` (TS `WindowRef.close()`) remains a window-close
request; an Exit or restart uses `quit_app()` from the host, or the app's
`quit()` (TS: `Application.quit()`), which takes the same path. `restart()` (TS: `Application.restart()`) takes it
too (`app.rs` `restart_app`) and marks the run; once `app.run()` returns, `run_app` calls
`nsh_core::restart::spawn_after_exit`, whose shell waits for the process to exit and for Launch Services to drop it
(an instance started before that gets a second Dock icon) before `open -n` starts the bundle again (the executable
itself outside a bundle). A development host (feature `dev`) only quits: `nsh run` ends with
its host and stops the dev server, so a host started again would be cut off from both.

Acceptance requires visible/hidden/minimized close, Dock reopen preserving
state and transfers, repeated reopen without duplicate windows, Quit while
hidden, a test's quit, and cleanup after run_app returns. Source implementation
and CI compilation alone do not prove those runtime behaviors.

## Activation policy

`AppOptions::activation_policy` (`ActivationPolicy::Regular` by default, `Accessory` for a menu bar app) is what
`run_app` gives `NSApplication.setActivationPolicy` before the app starts; `background` (Prohibited) takes precedence
(`app.rs` `activation_policy`). nsh.json's `macos.activationPolicy` reaches it on every path that starts a standalone
app, before the app's code runs: `nsh package` writes `LSUIElement` into the `Info.plist` (a key NSH reserves,
`nsh-cli` `apple.rs`) and `activationPolicy` into `app.json`, which `nsh-macos-app` reads (packages, and Rust apps
`nsh run` runs in place); `nsh run` and `nsh test` pass the development host `--activation-policy`
(`MacosConfig::host_args`). A dev server or a hot reload never changes it, and an embedded `AppView` leaves it to its
host app. Only Prohibited changes how windows take the keyboard (`window.rs` `in_background`, the agent's
`activate`): an accessory app's windows become key as a regular app's do. The Dock's features (the badge, the
attention bounce, reopening a retained window from the Dock) have no icon to show on in an accessory app, which
shows its window itself (`focus()` from its tray).

## Login item

`Application.launchAtLogin()` / `setLaunchAtLogin` (`nsh_core::desktop::LoginItemBackend`) is `login_item.rs`:
`SMAppService.mainApp`, the app bundle's login item, through `msg_send!` on ServiceManagement, which it loads with
`dlopen` when first used (it is not linked, as UserNotifications is not). `AppView::load` gives the engine the backend
(`EngineConfig::login_item`) only for `run_app`'s view (`surface.standalone`) with `AppOptions::login_item`, which
`nsh-macos-app` sets unless `NSH_APP_DIR` says `nsh run` runs it in place; the core calls it on its login item thread,
which ServiceManagement allows. On macOS 27 (checked with an ad hoc signed bundle) a bundle never registered reads
`notFound`, mapped to disabled; registering what is registered and unregistering what is not return no error; copies of
the app with one bundle id share the item. A call that fails is judged by the status it leaves, as a code alone does not
say which error it is (ServiceManagement declares four error domains, and an `NSError` may come from another still): a
registration that leaves the item registered (also `requiresApproval`, waiting for the user) is done, which covers
`kSMErrorAlreadyRegistered` and `kSMErrorLaunchDeniedByUser`; a removal is done when it leaves the item `notRegistered`,
or `notFound` (an error status) with `kSMErrorJobNotFound` in `SMAppServiceErrorDomain` (exported from macOS 15, so
compared by its value, which an `SMAppService` error reported from macOS 14.2.1 carries too), so a failed removal is not
taken as done on an error status alone. Of the rest, `SMAppServiceErrorDomain`'s refusals are `PermissionDenied`
(`EACCES`): of the signature, of authorization, of the user, and its "Operation not permitted", code 1, which
`SMErrors.h` does not list; the others are `EIO`. The error's message names its domain and code, and a refused call is
logged as a warning with the status after it (the release runner prints warnings).

## Packaged apps' logs

An app opened from Finder or the Dock has its stderr on `/dev/null`, so its lines go to the unified log through
`nsh_platform_apple::unified_log`, a `log` logger: `nsh-ios-app` and the iOS SDK's C ABI without `dev` install it,
and `nsh-macos-app` installs the desktop runners' logger (`nsh_engine::logging`: `RUST_LOG`, the rolling file in the
app's data directory) with it as the output (`unified_log::logger`, `Options::filtered`). The subsystem is the main bundle's identifier (the executable's name outside a bundle), the category the
record's target, with each category's `os_log_t` made once. Errors are `OS_LOG_TYPE_ERROR`; warnings (their text
after `WARN`) and info are `OS_LOG_TYPE_DEFAULT`, which the log stores and Console shows without "Include Info
Messages"; debug and trace are `OS_LOG_TYPE_DEBUG`. The text is logged `%{public}s`, a NUL in it written `\0`, in
entries of at most 960 bytes split between lines (the store keeps about 1 KB of an entry). What is logged is the
runners' rule: warnings, errors and target `js`, everything from info in development (`NSH_APP_DIR`, iOS's
`NSH_DEVELOPMENT`). Lines also go to stderr in development, and wherever else stderr goes but `/dev/null` (`fstat`
against `/dev/null`'s device: a terminal, a file, a pipe, launchd's `StandardErrorPath`) unless Xcode's console shows
the log already (`IDE_DISABLED_OS_ACTIVITY_DT_MODE`, `OS_ACTIVITY_DT_MODE`); a scheme with `OS_ACTIVITY_MODE=disable`
turns the process's log off, so they go to stderr under Xcode then. `os_log_with_type` is a C
macro: `src/os_log.c` wraps it in `platform_apple_os_log` (hidden, and outside the iOS SDK's exported `_nsh_*`),
which the crate's `build.rs` compiles with `cc` for Apple targets. The development host logs through `dev.rs` (to
the dev server while connected, to stderr otherwise).

## Keyboard focus for views

A mounted non-input view that is a focus stop participates in AppKit's key
view loop alongside native text inputs (`input::is_key_stop`, from
`ViewProps::focus_stop`): one listening to `onPress`, or any
`focusable={true}` one, which needs no press listener (a chart in a pressable
card). Disabled accessibility state, removed press listeners (of a view not
`focusable={true}`), `focusable={false}` (a backdrop that closes an overlay),
hidden views and views leaving the tree exclude a stop (a focused one gives
the focus to the root). Hidden includes what the core hides without hiding an
NSView, which AppKit's key view loop would still stop at: a view with no area
(each view of a `display: none` subtree gets an empty frame;
`NshView::seen_by_keys`, as the headless driver's stops are shown views). A
`visibility: hidden` view's NSView is hidden. Inputs' fields and hosted views follow the view of
ours holding them; an input's field is no stop either when the input is
disabled or `focusable={false}` (`text_input::held_stop`), and the focus
leaves one a batch hid for the root (`input::release_hidden_focus`), so no
key acts on what cannot be seen.
Tab/Shift+Tab stay within the newest modal and advance from the currently
focused stop. The root and passive layout views stay outside that loop.
AppKit gives each popover panel its own key view loop. For each Tab,
`text_input::KeyLoop` follows the panel's loop after the view named by
`ViewProps::tab_after` and then resumes the owner's loop. Shift+Tab follows
the same links in reverse. AppKit's own links stay unchanged.

A modal remembers the input or Tab stop that had the focus when it was
presented (`ModalNav::focus_before`, held weakly) and gives it back when it
closes, if the focus fell to the root or the window meanwhile: Escape on a
popover returns to its trigger. A field edits in the window's shared field
editor, which leaves the tree when editing ends, so the input that owns the
editor is what is remembered; it comes back through `focus()`, with the caret
at the end and its text not selected. A view that can no longer take the focus
(disabled, no longer a stop, `pointerEvents` none, hidden, detached)
is skipped, and so is one a newer modal still covers: nothing under the
newest modal is focused. When a lower modal closes under a newer one, the
newer one that remembered a view of it remembers the lower one's instead, so
closing it later returns to the view that opened the stack.

A left press moves the keyboard focus to the innermost `focusable={true}` view
under it (`input::down`, `explicitly_focusable`), as the other desktops'
widgets are focused on a press. A press on a view that is not `focusable` leaves
the focus where it is, except that a press outside a field that edits ends the
editing (the root takes the focus) unless it starts a text selection, as on
Windows and in browsers: a list's keys then reach the app, not the field. The
root refuses AppKit's own first-responder move during a press, so `input::down`
alone decides.

Focused stops update the existing `focus:` interaction state and report
`onFocus` / `onBlur`. On a stop that takes presses (`input::is_key_control`),
unmodified Return, keypad Enter and Space emit PressIn/PressOut/Press once on
key-down after the raw key and its capture rule, if the key was not captured;
auto-repeat and key-up are consumed without another activation. App
keymap monitors let those activation keys reach the control instead of
triggering a global Enter/Space binding; only the focus' own bindings
(`KeyOptions::for_focus`, `Keymap::find_at`) take them first. A stop that takes no presses is not
activated: its keys, Return and Space too, go to the app's keymap (the
component binds them while focused), then to keyboard scrolling. Modifier
shortcuts keep their existing priority, and a captured key never activates the
control. Accessibility focus also moves
keyboard focus to Tab stops.

Only root views retain a surface reference. A focused child's keyboard callbacks
resolve its surface through ancestors; pointer and drawing callbacks keep their
existing root-only lookup. This avoids attaching per-button monitors or changing
the public event protocol.

Checked with synthesized keys and clicks (Tab, Return, Space, Escape, a
click): Tab between pressables, Return and Space pressing the focused one, Tab
staying in a transparent modal, and the focus returning to the trigger after
Escape or a click outside; a single-line and a secure field getting it back
with the caret at the end (a character typed after Escape is appended); a
trigger disabled meanwhile staying unfocused; a lower modal closing under a
newer one leaving the focus alone, and the newer one's Escape returning it to
the stack's trigger. `tests/native/keyboard.rs` adds a real `AppView` check of
the raw path (below). Still to check natively: Shift+Tab, mixed inputs and
buttons, disabling or deleting a focused control, screen-reader focus and
window deactivation.

### Checking raw keys

The native checks run without a window server for the converters' unit tests, and in a desktop session for the
`AppView` ones:

```sh
cargo test -p nsh-platform-macos --features dev
cargo test -p nsh-platform-macos --features dev --test native -- --ignored
# Only the raw-key checks (launches the application first, as the other checks do):
NSH_KEYBOARD_CHECK_ONLY=1 cargo test -p nsh-platform-macos --features dev --test native -- --ignored
```

`tests/native/keyboard.rs` mounts two focusable pads in a real window and sends `NSEvent`s to it. It checks the
mapping a listener receives (a plain `a` with physical code 0, Shift+A keeping its case, Option+A keeping the layout's
`å`, Enter / ArrowLeft / F5 by virtual key code, `isARepeat`), that the press reaches the focused view and its
enclosing listener once, Shift's `flagsChanged` down/up with two Shift keys, a release whose press was never tracked
classified from its cleared flag, `captureKeys: "all"` taking Tab and leaving the focus, an uncaptured Tab moving it,
and a named capture matching `shift+a` through the shortcut vocabulary. The portal check then mounts two sibling overlays
and verifies that the focused portal's logical ancestor (`ViewProps::key_parent`) hears its keys and captures `x`,
while the other portal's `tab` rule neither hears nor captures (Tab is reported uncaptured). Menus' key equivalents under
a capture and the input method are not in it.

`tests/native/keymap_ime.rs` runs on its own with `NSH_IME_KEYMAP_CHECK_ONLY=1`: a hosted `NSView` implementing
`NSTextInputClient` keeps Enter, Escape, Left, Space and Backspace while marked text is set, and its shortcuts
resume after unmarking. It also checks a standard `NSTextView` and an ordinary focus stop. It needs an unlocked
desktop and the test window to be key so AppKit runs the actual keyboard monitor; when a terminal keeps the
keyboard focus, launch the built native test as a macOS app through LaunchServices. Set
`NSH_IME_KEYMAP_SCREENSHOT` to a PNG path to capture the results. Marked text is set through the protocol,
so this checks native dispatch deterministically rather than a particular system input method.

`tests/native/secure_keymap.rs` runs on its own with `NSH_SECURE_KEYMAP_CHECK_ONLY=1`: an `NSSecureTextField` hosted
in the surface, with the focus, types `aqws` and Backspace (`aqw`) while `when: "always"` bindings of `q` (consuming), `w` (passing
through) and Backspace stay silent and `mod+k` still fires; with the focus on an NSH view, `q` and `w` fire. The keys go through
`-[NSApplication sendEvent:]`, whose local monitors run whether or not the window is key, so it runs on a locked desktop.

For a real surface, with a window server and a keyboard:

```sh
cargo build -p nsh-cli        # ./target/debug/nsh
cat > /tmp/raw-keys.tsx <<'EOF'
import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

function App() {
  const log = signal("none");
  const note = (e: any) =>
    log.set(`${e.key} text=${e.text ?? "-"} physical=${e.physical ?? "-"} shift=${e.modifiers.shift} captured=${e.captured}`);
  return (
    <View style={{ flex: 1, padding: 40, gap: 12 }} onKeyDown={note}>
      <View testID="pad" focusable captureKeys={["Tab", "shift+a"]} onKeyDown={note} onKeyUp={note}
        style={{ height: 80, backgroundColor: "#333" }} />
      <View testID="second" focusable style={{ height: 80, backgroundColor: "#666" }} />
      <Text>{log()}</Text>
    </View>
  );
}

mount(() => <Window id="main"><App /></Window>);
EOF
./target/debug/nsh run /tmp/raw-keys.tsx --target macos
```

1. Click the dark pad (the press focuses the `focusable` view; its `focus` ring shows), or Tab to it. The status line
   shows `none` until a key arrives.
2. Press `a`: the line shows `a text=a physical=0 … captured=false`; release shows the same key with `text=-`.
3. Press Shift+A: `A text=A … shift=true captured=true` (the `shift+a` rule). Press Option+A on a US layout:
   `å text=- … captured=false` (Option types a layout character, and the text preview is withheld), or the character
   the active layout types.
4. Press Tab: the focus stays on the pad (`captured=true`); with `Tab` removed from `captureKeys` it moves to the
   second pad.
5. Press Return and Escape: they are reported, and their defaults still run (activating a focused control, going
   back), because the pad's rule does not name them. Add them to `captureKeys` to see the defaults suppressed.
6. Press Cmd+Q: the pad's capture list does not name it, so the app menu still quits. Press Cmd+R in a `nsh run`
   (dev) session: it still reloads. With `captureKeys="all"` the pad takes Cmd+Q as well (the menu gives way to a
   capture, as app shortcuts do), but Cmd+R still reloads, because the dev host's reload is never captured.
7. Hold Shift: a `Shift` key-down is reported; release it: `Shift` key-up. Switch to another app while holding Shift,
   then release it there and come back: no release is reported (the transition happened where NSH could not see it),
   and the next Shift press reports a press.
8. Focus a text field elsewhere in the app and type: the field edits as before, and the raw listeners do not hear it.
   Compose with an input method: the composition and its commit are the input's, not raw key events.

## Shader pictures

Effects, transitions, screen shaders and pages' and dialogs' overlays read pictures of views: `renderInContext:` of
the host's layer tree, on the main thread, at the window's backing scale, into a bitmap context the shader view keeps
(`Canvas`, made again only for a new size), then copied into the renderer's texture. Measured with `nsh test --target
macos` on an Apple silicon Mac (debug build, the gallery's 390 × 844 point window at 2x, 780 × 1688 pixels):

| What | Pictures | Main thread |
|---|---|---|
| A whole-window picture (a screen effect reading the surface) | one | 14 ms median (13.7 to 27), upload 0.6 to 1.7 ms |
| A screen effect running on `nsh.time` over still content, 3 s | none after the first, 363 frames shown | its frames only |
| Scrolling under a screen effect reading the surface | one per frame (50 for 52 frames) | about 14 ms a frame |
| A page pushed through its `transitionShader` (350 ms) | both sides on the first frame (27.7 ms), the live side on the next 11 (about 17 ms each, three settling frames and eight after views under the stack changed), none after | about 215 ms in all |
| The page leaving | both sides, then the live side twice | about 59 ms in all |

The work grows with the pixels pictured, so a larger window costs about as much more as it has pixels. Pictures are
taken only when what they show changed:

- a shader whose program reads its children (`sample_content`, `sample_to`) pictures them on the display frame after
  the core marks them (`MountItem::ShaderInput`) or a view in them changed or scrolled, at most once per frame; one
  that only draws over them, from `nsh.time` and its uniforms, never pictures them again;
- a backdrop reader pictures what draws under it, only its box and `overflow` and only the layers that draw there,
  after a view under it changed where it reads (a scroll view under it pictures every frame it moves; an animation
  over it or elsewhere, none), and gives the shader only pixels that differ from the last;
- backdrop readers due in the same frame near each other (a tab bar of glass buttons, a row of glass cards) share one
  picture of their union when the layers only the others leave out draw nothing where each reads
  (`shader::share_backdrops`, [shaders.md](shaders.md) "Shared backdrops"): one `renderInContext:` for the group, each
  reader's part the pixels its own picture would have;
- a screen effect reading the surface pictures the whole window after any change in it, so one over a spinner, a list
  that animates or a scroll pictures every frame that runs;
- a screen effect added to a window off screen may find the root's new container not in its layer yet: its picture
  stays due, with no frames running for it, until the window shows (`shader::window_shown`), whoever shows it;
- a page's or a dialog's overlay pictures both sides once, the live side on the next three frames and after a view
  under its host changed. Before, it pictured the whole stack on every frame of the run.

## Foreground blur transitions on macOS

Use a stable wrapper View around an Image or LiveImage with a single
filter blur, transitionProperty "filter", transitionDuration 280 and
transitionTimingFunction "ease-out". Commit blur(18px) first, then change
the same View to blur(0px) or none when its content becomes ready. The first
style applies immediately; readiness must change after that style reaches
the native view. A change in the same initial commit is also a first style.

The shared transition interpolator handles one blur and the empty list,
starts interruptions from the displayed radius, and snaps under reduced
motion. Other filter lists apply immediately. The macOS Visual owns one
CIGaussianBlur on the wrapper's CALayer.filters; frame ticks update its
inputRadius and zero removes it. This is foreground content, including image
child layers. The wrapper keeps animated blur out of Image's baked effect
variants and does not decode images on animation frames. Views without blur
allocate no filter or animation track. Image nodes retain their existing baked
blur-before-color pipeline and reload when their own filters change; they do
not receive an additional layer blur. No other backend's renderer changes.

Verification: run the foreground_blur unit tests in nsh-core and
nsh-platform-macos. Native acceptance still needs compositor output at
18 points, midway and zero, with a changing LiveImage source and no backdrop
blur; in-process renderInContext/cacheDisplay screenshots omit layer filters.

## File drag metadata

`file_drop.rs` registers for `public.url` alongside file URL, file promise and image
types. It uses `nsh_core::platform::web_link` on the `public.url` flavour to accept
absolute HTTP(S) links. Plain text remains a text drag. The backend keeps the offered
URLs and MIME types from entry through target changes and sends them with
`onFileDragEnter`. Finder file references are resolved with `filePathURL` so apps can
preview filenames. Drop uses the same classifier and converts `draggingLocation` to
the event root for `pagePosition`, as mouse events convert `locationInWindow`.

A drag carrying links uses `FileContents` for both entry and drop, with local file
URLs in `uris` and normalized web URLs in `links`. Each pasteboard item contributes
one representation, preferring a local file URL, then a file promise, then an inline
image, then a web link. Each field preserves the order of its items. On entry, promised
files and inline images advertise their MIME types through `FileContents`, and their
bytes arrive on drop. An input inside a drop destination routes a link drag to
the destination, and an input outside one uses AppKit's usual text handling.

For file and picture items, `file_drop::offer` uses the same preference as
`system::paste_item`. It keeps the local file URL when the file is readable (a
directory counts), the item has no picture, or Finder supplied its icon as the picture.
Other items use the first picture type with data, which can come beside the URL of a
file in another app's container. The app probes file readability only when it needs to
choose between the file and the picture. When all accepted items are local file URLs,
entry uses `FileDrop` and drop uses `FileDropAt`. In other file-only drags, a file
promise takes precedence over inline pictures and keeps the source's filename and format.
If AppKit's receivers cannot be matched to pasteboard items, drag-wide
promise precedence delivers the usable promises alongside independent web links.

The drop copies inline picture data on the main thread (`take`). A background queue
reads regular files and converts TIFF and BMP pictures to PNG (`contents_of`), with the
same file limit as a file pick. Pipes and devices are excluded because reading
them may never end. The backend requests promised files on drop and delivers the
event once those files and any inline pictures have been read. The drop operation
prefers Copy and falls back to Generic if the source offers it (`drop_operation`).
Move and Link operations are refused, including at `prepareForDragOperation:`.
