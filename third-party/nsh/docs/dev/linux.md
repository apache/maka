# The Linux backend (GTK 4)

`crates/nsh-platform-linux` renders NSH apps with GTK 4 widgets and lays text out with Pango. `crates/nsh-linux-host`
is its development host (`nsh run --target linux`, the default on Linux), `crates/nsh-linux-app` the release runner of
`nsh package --target linux`. Like the macOS and Windows backends, it follows the mobile backends' design (one native
view per node, the core lays everything out); the GPUI backend (`gpui.md`) is a separate effort. User-facing page: `website/docs/linux.md`.

**Window model v2:** the main window this page describes is the invisible app host. It is made and never shown:
the windows the app declares with `<Window>` (each a `gtk::Window` of its own) are what shows, and a launch shows no
window until the app opens one. `defaultVisible` and the main window's `show()` no longer apply.

## Building and checking

The crates need the GTK 4 (≥ 4.14; Pango from 1.50 on, the app's fonts going through Fontconfig) development
packages (`libgtk-4-dev` on Debian / Ubuntu, `gtk4` on Arch, `gtk4-devel` on Fedora), for web views WebKitGTK 6.0's
(2.42 or later: `libwebkitgtk-6.0-dev` on Debian / Ubuntu, `webkitgtk-6.0` on Arch, `webkitgtk6.0-devel` on Fedora),
and, for QuickJS, clang. GStreamer needs no development package: sounds (`sound.rs`, the feature `sound`) load
`libgstreamer-1.0.so.0` and `libgstapp-1.0.so.0` at run time (`gst.rs`), so an app starts without GStreamer and a
sound's load then fails naming the library missing; without the feature `sound_off.rs` fails every load as
`not-supported`. Running the sound tests needs GStreamer and its base plug-ins installed. Running the widget tests
on a virtual display (`xvfb-run`) needs Xvfb (`xvfb` and `xauth` on Debian / Ubuntu, `xorg-server-xvfb` on Arch,
`xorg-x11-server-Xvfb` on Fedora). Off Linux the crates are empty (like the other platform crates off their targets), so check them on
Linux:

```sh
cargo clippy -p nsh-platform-linux -p nsh-linux-host -p nsh-linux-app --all-targets   # with web views (the hosts' default)
cargo clippy -p nsh-platform-linux --all-targets   # without: web views as placeholders
xvfb-run -a cargo test -p nsh-platform-linux --features webview   # tests that make widgets run where a display opens
cargo build -p nsh-linux-host             # ./target/debug/nsh-linux-host
```

The Linux binaries are built for the machine itself, so the CLI finds them in `target/<profile>` (not
`target/<triple>/<profile>`) and builds them first in a checkout; `cargo xtask dist` on Linux puts them in
`dist/nsh/runtime/linux/` (`docs/dev/tooling.md`, `embedding.md`). CI: `.github/workflows/linux.yml` (Ubuntu 24.04:
clippy and tests of the Linux crates, the CLI, `nsh-dev` and xtask). The backend's tests that make GTK widgets all run
on one thread of their own (`gtk_test.rs`: GTK keeps the thread that initialized it as its main thread, and each test
runs on a thread of its own), in a window where they need GTK to lay out and draw; without a display they do not run,
and CI runs them on Xvfb. They run on X11 only (Xwayland on a Wayland desktop): a Wayland session without Xwayland
fails them rather than leaving GTK blocked in a popup's configure, so run them under `xvfb-run -a` there. One
test needs Wayland and starts a headless sway of its own: `window::tests::a_token_is_the_only_activation_on_wayland`
(`--ignored`, with `sway` installed; CI runs it).

Features: `js` (default; JS apps; without it the crate only runs Rust apps and links no QuickJS), `dev` (the dev
server client, log forwarding, the error overlay: `dev.rs`) and `webview` (web views with WebKitGTK 6.0, the `webkit6`
crate: `native/web.rs`; without it a `WebView` shows a placeholder). `webview` is off in `nsh-platform-linux` itself,
so an embedding GTK app decides whether it links WebKitGTK, and on by default in `nsh-linux-host` and `nsh-linux-app`
(their own feature `webview`). TSX apps use these defaults. Generated Rust app runners turn off default features;
the app enables `nsh-platform-linux`'s `webview` feature in its own Cargo dependency when it uses web views. Cargo
unifies that feature with the runner's platform dependency, so only apps that enable it link WebKitGTK.
With `webview`, the release runner opens `libwebkitgtk-6.0.so.4` with `dlopen` for its first web view
(`native/webkit.rs`), so only a packaged app that shows one needs WebKitGTK 6.0 installed (`libwebkitgtk-6.0-4` on
Debian / Ubuntu; GNOME desktops have it). Its `.deb` and `.rpm` depend on it when the app may make one or `nsh.json`
grants web views (`linux_web_view` in `nsh-cli`'s `package.rs`). `cargo xtask dist` builds both with web views when `pkg-config` finds `webkitgtk-6.0`, else without them
(`--no-default-features`, with a warning), so a distribution made without WebKitGTK's development files still
works and its runner only needs GTK.

WebKitGTK runs its web and D-Bus proxy processes in a bubblewrap sandbox and ends the whole app (`g_error`, "Failed
to fully launch dbus-proxy") when bubblewrap cannot set one up, which happens where unprivileged user namespaces are
restricted (Ubuntu 24.04's AppArmor, `kernel.apparmor_restrict_unprivileged_userns`). Before opening WebKitGTK,
`native/webkit.rs` runs `bwrap` once as WebKit would (not under `WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS`, nor in
Flatpak, Snap or Docker, where WebKit does not use it); when that fails, web views are unavailable and the error log
carries bubblewrap's reason, as when WebKitGTK is not installed.

## Architecture

- **One widget per node.** Each node is an `NshView` (`view.rs`, a `gtk::Widget` subclass). The core lays everything
  out, so a view never measures itself: its parent places it in `size_allocate` at the core's frame (origin, scroll
  offset, sticky shift and transform in one `gsk::Transform`, the offset at whole points as GTK places its own widgets);
  frames are kept as `f32` points and the integer
  allocation only bounds picking. `snapshot` draws, in order: shadows and background (`decor.rs`), the content (text,
  image, canvas), the border, the children, hosted GTK widgets (`ViewState::natives`: text editors, videos, web views),
  then the outline. As in CSS, a child placed over the border covers it. A view that clips (`overflow: hidden`, a scroll
  view, an image) clips its children to its rounded border box, and a web view, video or native component is filled by its
  widget: their border is drawn after the children and the widget (`ViewState::border_over_children`).
- **One hop per commit.** The engine runs on its own thread (`nsh_engine::Engine`); its sink queues each commit and wakes
  the main loop once (`MainContext::invoke_with_priority`), and the main thread applies every queued batch in order
  (`surface.rs`, `mount.rs`). The wake-up runs at `G_PRIORITY_HIGH_IDLE` (`DRAIN_PRIORITY`): after input, before the
  frame clock lays out and paints. At the idle priority of a plain `invoke` it waits for a loop with nothing else to
  do, and while frames cost more than a refresh the next paint is always due first, so the app would get no commit
  and no frame. `invoke` closures must be `Send`, so they find their surface by key in a thread-local map; no globals
  are shared between surfaces.
- **Resizes wait for the layout** (`Surface::await_layout`, as on Windows and macOS): when GTK allocates a window's root
  view a new size, in the layout phase of the frame that shows it, the main thread waits for the engine to report the
  root laid out at that size (`MountSink::resized`, `MountSink::root_resized`, which follow the batch of the turn that
  applied the size) and applies the batches it sent before the root allocates its children, so the frame paints the new
  size with its own layout instead of the last size's, which would leave the content one frame behind the window's edge
  for the whole of a drag. It does not wait for the engine to run everything due (`EngineControl::flush`, which the wait
  for input uses), which a busy app such as a terminal's output keeps extending. The wait and the batches it applies add
  to the frame, so a resize waits only in a frame expected to end at least 1 ms within the 8.3 ms frame budget
  (`ResizeCosts::wait`). The surface measures every resize, waited for or not: how long the engine takes to report the
  layout (by its own thread's clock), applying the batches, and the rest of the frame as the frame-rate monitor counts
  it (before paint to after paint, less the wait, and the batches applied since the frame before). The wait gets what
  the budget leaves after applying and painting, less that millisecond, at most the answer budget of a frame that
  animates (3 ms, and 40% of the refresh), and happens only when the engine's last answer came in that time. The two
  frame costs are the latest, or more while a larger one fades by a sixteenth a resize, so the frame keeps to the budget
  when they vary; a wait the last answer misjudges ends at its deadline, within the budget all the same. An app whose
  resizes cost more (a large terminal's, in a debug build) resizes as before: the frame paints the last layout and the
  next one catches up. So does a surface's first resize, before anything was measured. An engine that misses the wait is
  not waited for again until it reports a layout. GTK is allocating the window meanwhile, so only batches are applied
  there: the first task for the main thread, error or other root's report ends the wait and is held, with what follows
  it, for the drain after the frame. A resize GTK allocates while the engine's messages are applied (a batch shows a
  window it opened, which GTK sizes as it shows it) does not wait.
- **Text is typeset on the engine thread** with a Pango font map of the engine's own (Pango objects are not
  thread-safe, and GTK's font map belongs to the main thread). App fonts are loaded into a Fontconfig configuration
  built once per list of registered files and attached to every map, the engines' and the main thread's: building
  one loads the system's setup and scans each app font, too slow to repeat for each new engine. A new font gets a
  new configuration; configurations already used by shaping threads stay immutable.
  The final layout is plain data, per glyph run the font's
  description, glyph ids and positions; the main thread loads the same fonts by description from GTK's font map and
  draws `gsk::TextNode`s where the engine put them. Hinted metrics and rounded positions are off on both sides, so
  what was measured is what is drawn (`text.rs`). A line without a `lineHeight` is its font's ascent,
  descent and line gap tall, the gap half above and half below, as a browser's `line-height: normal` is. Pango's own
  lines leave the gap out, so `natural_line_heights` sets the height on each span; a `lineHeight` does not count it.
  Lines without characters (an empty text's, the one after a final break) take their height from attributes that
  reach past the text's end.
- **Animations run on the frame clock**: native animation values (`animation.rs` over `nsh_core::animation`, the
  Android animator's design), JS frame requests, `LayoutAnimation`, style transitions and keyframes (`transition.rs`;
  curves, interpolation and timing in `nsh_core::transition`, shared with Windows, GPUI and macOS), scroll glides and
  navigation transitions all run in the root's one tick callback (`surface.rs`; the last three as the surface's frame
  callbacks, `Surface::add_frame_callback`), which exists only while something animates; image fades and shader views
  keep tick callbacks of their own, as they only draw. The frame clock stops while the window is not shown (minimized,
  hidden, throttled by the compositor). Frame callbacks report what they have left (`Next`: done, drawing only, or a
  deadline), and `Surface::keep_deadline` keeps the earliest deadline (the graph's, a callback's; every running
  callback's is now after a batch, which may change what it has left) with one `glib::timeout_add_local_once` timer
  50 ms past it: if no frame ran since it came due, it runs one at GLib's monotonic time (the frame clock's), so
  animations end and report it on time without frames ("Deadlines" in docs/dev/animation.md). Drawing-only work (an
  endless animation, a JS frame request) waits for the frame clock. The tick callback sits on the clock of a window that
  shows (`window::tick_root`: the main window's, else one of the app's own), and moves whenever the main window or
  an app window maps or unmaps, so a frame asked for while no window shows runs once one does.
- **Embedding**: `AppView` (`app.rs`) is one surface as a widget; `run_app` opens one in a window. `set_ui_sets`
  serves the UI sets beside the runtime's modules (`nsh/base` by default; an app with Rust components of its own passes
  `nsh_base::registry()` and its sets).

## How each area maps to GTK

| Area | Module | GTK |
|---|---|---|
| Text | `text.rs` | Pango layouts on the engine thread, `gsk::TextNode` glyph runs; colors and decorations read per cluster from the spans (a layout is reused for texts that only differ in them); cap / x height from the font's OS/2 table (HarfBuzz); selectable text's range selection, desktop style (below) |
| Selectable views | `selectable_view.rs` | One selection across the texts of a `selectable_view` view's subtree (`nsh_core::selection`'s model; depth-first order, an area inside another is part of it), driven from `input.rs`'s pointer handlers, so simulated drags select too: a mouse press in an area presses the model (GTK's double-click time and distance count clicks, Shift+click extends), a drag past 3 pt (10 pt over a press target, which then does not fire) drags it, dragging past a scroll view's edge around the area scrolls it; texts draw their part with the `selectable` highlight and run no selection of their own; the area view takes the focus while it has a selection (Ctrl+A / Ctrl+C / Ctrl+Insert / Escape, the menu's Copy and Select All), any press elsewhere but on a control (`input::keeps_selection`) or the focus going to another widget of the window clears it (one selection per surface; a GTK menu, an anchored overlay, an alert or a dialog over it only borrows the focus, and its texts changing takes the focus from no widget), a finished drag sets the primary selection |
| Decoration | `decor.rs` | GSK nodes: box shadows, colors, gradients, inset shadows, borders (under the children, over them in a view that clips), outlines, filters |
| Images | `image.rs` | Loaded through the core's shared loader and decoded images (`docs/dev/images.md` "Loading and memory"): decoded at the view's size bucket (the `image` crate's `thumbnail` when shrinking, GDK's PNG / JPEG / TIFF loaders otherwise, the `image` crate for GIF and WebP), textures in the process's image budget, leased by the views showing them; a view that grows loads the next bucket; animated GIF / WebP play on timers of their frame delays (paused while unmapped); blur and tint at draw time |
| Canvas | `canvas.rs` | The recorded drawing replayed with Cairo into an image surface at the surface's (fractional) scale, shown as 256 px texture tiles; animations redraw only their damage over the kept pixels of the drawing's static part, canvases out of sight wait (`docs/dev/canvas.md`); `fillRect` / `fillText` set the current path aside once (in device space) until an operation uses it; shadows blurred into a mask; conic gradients as mesh patterns; images are decoded in Cairo's format on the loader's threads and drawn from the texture's own pixels, a large one in pages of its own that go back to the system when it is dropped (`canvas/pixels.rs`) |
| Shaders | `shader.rs` | `nsh_engine::shader`'s frames as `GdkMemoryTexture`s (`docs/dev/shaders.md`): a fill under text, images and children; an effect, a running transition and the root's screen effect or transition instead of the children, whose render nodes the window's renderer renders into a texture (`gsk::Renderer::render_texture`) when GTK drew any of them again, downloaded as the shader's content or `sample_to`; what is behind a view the surface's views drawn anew up to it (`shader::skipped`; the widgets they host up to it as GTK last drew them) once a frame is painted after a view behind it changed, given to the shader when its pixels changed; pages and dialogs through a shader as a `NavPainter`'s node in a layer over the stack or the root, on the shader's own transition clock |
| Scroll views | `scroll.rs`, `nsh_core::scroll` | Offsets of their own (`ScrollState`, with the physics and gestures in `nsh_core::scroll`, shared with Windows and GPUI; `scroll.rs` draws the indicator and spinner and handles the window's keys), reported as UIKit's `contentOffset`; wheel / touchpad / touchscreen scrolling with UIKit-like deceleration, snapping, paging, sticky cells, rubber banding for touch drags (mouse drags never scroll: they are the app's, for pans, responders and text selection; pull to refresh needs a touchscreen); an indicator that fades (it shows while the mouse moves over the view, as overlay scroll bars do) and that the mouse drags as a scroll bar (a mouse press within 12 pt of the edge on the indicator, faded or not, drags it as a scroll bar's thumb: the content moves the other way, so the thumb follows the pointer); it runs along the part of the view the scroll views and clips around it leave in sight (`NshView::visible_bounds`, `ScrollState::thumb_within`), so a horizontal scroll view taller than the vertical one it is in (an `Editor`'s lines) keeps its bar at the bottom of the viewport; a built-in bar (`StickyCell::pinned`) is shifted to that same visible part (`nsh_core::scroll::visible_bar_shift`), and a parent that scrolls or a clipping ancestor that resizes walks only branches holding a nested scroll view (`scroll_count`) to pin those bars again; the keyboard (arrows by 40 pt, Page Up / Page Down and Space / Shift+Space by a page, Home / End) scrolls the view around the focused widget or under the pointer while no field has focus; a widget that gets the focus (Tab, a click, `focus()`) is scrolled into view, animated (one taller than the view that shows already stays: a web view the height of its page, clicked or opening its context menu); a zoomable scroll view (`maximumZoomScale` above `minimumZoomScale`) zooms with touchpad pinches, two-finger touch pinches and Ctrl + wheel around the pointer and with `zoomTo`, scrolls both ways while zoomed, centers content smaller than the viewport (`centerContent`), hides its indicator, and places and scales its children through the GTK allocation transform, which picking, conversions, accessibility and snapshots follow |
| Input | `input.rs`, `nsh_core::input` | Its own hit testing over the views (GTK's `pick` ignores `overflow: hidden`, `hidden` and `box-only`; hosted widgets are picked inside with GTK's; outside a view's bounds only in its `Overflow` area); touches for the responder system, with `panActivation` gates (the scroll views around wait for the pan to fail; `TouchEvent::activated`); native presses, long presses, hover and pressed states (a hosted widget takes its own clicks: only an `Input` listening to presses hears a press on its field, `onPressDown` as it goes down, then the focus GTK gives it, then `onPressUp` and `onPress`, as the terminal reports them; no view around it does), `onMouseEnter` / `onMouseLeave` / `onMouseMove` (one pick per mouse move, shared by the hover, the scroll views' thumbs, the link of a text under the mouse and, over a web view's page, `shields_page`); pan / pinch / rotate animated values (Ctrl + wheel pinches); wheel, touchpad and touch scrolling routed to scroll views (only touches drag them): wheels go to views along their axis, and a scroll stays on its view until it ends (touchpad gesture; wheel notches within 200 ms); the decisions over plain data (what a pointer may start, a press's events, a finger's consecutive taps, hover changes, hit areas, pinches, wheel latching, auxiliary mouse clicks) are `nsh_core::input`'s, shared with the other desktop backends |
| Text inputs | `text_input.rs` | `gtk::Text` / `gtk::TextView` in a `gtk::ScrolledWindow`, hosted at the content box; the view draws the decoration, a per-input style provider clears GTK's (an animated `color` goes to a second one-rule provider, so frames do not reload the sheet); edit counts drop stale JS values; a user edit reports `onChange` once the main loop is idle (or before a submit or blur), so a text view's paste over a selection, undo and redo (a deletion and an insertion) report their result once; offsets converted between UTF-16 and characters; a multiline input's `lineHeight` is pixels around its paragraphs, and a paragraph with a fallback font (CJK in a Latin font) has a tag that shrinks it onto the main font's baseline, so typing one moves nothing; without a `lineHeight` a line is as high as a text's, the font's line gap in it, but a paragraph is whole pixels high: it is rounded down where rounding up would no longer fit the box measured for the text; there each font of a paragraph has its own tag, whose factor fits it into the lines of the highest font, or of the input's own where more than a few words stand without the highest; where the fonts' centers are so far apart that lines of Chinese alone would overlap (Liberation Mono), the two share the height; that depends on the text alone, so a new width changes no tag, and a wrapped line without the font that leads is lower than the others (`LineBoxes`); a press outside a field ends its editing (`input::down`, `text_input::blur_in`) unless it starts a text selection, as on the other desktops; return does what `submitBehavior` says (see "Keyboard") |
| Navigation | `navigation.rs` | The decisions shared with the other desktops (`nsh_core::navigation`: the screens a stack shows and the user popped, transitions' timing, easing and offsets, what going back acts on); pages are child views, only the top one (and the one below during a transition) child-visible; NSH draws no header: a page's `header` (the app's view) is a child of the page that the core places at its top, as wide as the page, with the content below it and kept above it (the system header's items of iOS and Android stay hidden); the opaque page backdrop follows the surface's `background` token and color scheme, composited over the libadwaita window color (also the fallback when unset). `contentBackground={false}` or an opaque page fill hides the backdrop; departing pages leave as a `gtk::WidgetPaintable` image; Escape (unless a text field has the focus: Escape leaves the field), Alt+Left, the Back key and the mouse's back button send `onBackPress` to the top page when the app listens and pop natively unless its `popOnBack` is false (a stack inside the newest dialog first, else that dialog gets the close attempt, `"cancel"`, and closes when `closeOnEscape`; without a dialog, the app's back listeners hear it before the stacks, and `Command::Back` goes on when none takes it) |
| Dialogs (`Dialog`) | `navigation.rs` | Children of the root above the app's views, at the size of the surface, sliding up or fading in: transparent layers with no look of their own, showing only the app's popup and backdrop (`presentation` is ignored); the views under the newest dialog cannot take the focus (`can-focus` off), and the widget that had it when a dialog opened gets it back when it closes |
| Alerts (`AlertDialog`) | `system.rs` | GTK widgets the root hosts over the app's views (not separate windows: they stay with an embedded surface and never block the main loop) No text field yet: an alert's `input` is left out and its answer has no `value`. |
| Video | `native.rs` | `gtk::MediaFile` (GStreamer) in a `gtk::Picture`, or `gtk::Video` with `controls` |
| Web views | `native/web.rs` | `WebKitWebView` (WebKitGTK 6.0, feature `webview`) hosted in the node's view like a video (mapped only while the view has a size, and loading only once mapped: with WebKit's DMA-BUF renderer a page loaded before its view is mapped sometimes stays blank for good), so it stacks, clips, fades and transforms with NSH content (dialogs, alerts and later siblings draw over it; departing pages keep its last frame in their `WidgetPaintable`): no composition surfaces. iOS's bridge (`window.nsh.postMessage` through a script message handler), injected scripts as top-frame user scripts, `javaScriptEnabled` as `enable-javascript-markup`, `scrollable: false` as a user style sheet hiding the top document's overflow, `allowsBackForwardNavigationGestures`, user agent; the `webview` capability decided in `decide-policy` (for frames too: WebKitGTK does not tell them apart); responses it cannot show are refused, not downloaded; website data per app id in a `NetworkSession` (`$XDG_DATA_HOME/<app id>/webkit`, cache in `$XDG_CACHE_HOME`), which lives as long as one of the app's web views does, so an app without web views (one left running in the tray) doesn't keep WebKit's network process; session cookies end with it; an ephemeral session of its own for an `incognito` web view; the URL schemes the app serves (`url_scheme`) registered on the web context once each, as secure and CORS-enabled, and answered per web view (`native/web_scheme.rs`; answers from other threads queued on the main context, requests cancelled when the web view commits a new page or goes); the page's `prefers-color-scheme` follows GTK's settings, which follow the app. Pointer events GTK would send to a clipped-off part of a page are kept from it (`input.rs`); Escape a focused page does not use leaves it, Alt+Left / Alt+Right / Back / Forward and the mouse's side buttons move in the page's history first |
| Native components | `native.rs` | `AppView::register_component(name, factory)`; a `NativeComponent`'s widget fills the node's view; `ComponentContext::emit` / `set_size` from any thread |
| Accessibility | `access.rs` | `GtkAccessible` (AT-SPI): roles from `role` / text / press handlers / labelled images, labels, descriptions, values, states; `accessibilityElementsHidden` and `visibility: hidden` (as in a browser) hide the subtree (`AccessibleState::Hidden`); `testID` as the widget name; live regions emulated with `gtk_accessible_announce`; children in tree order, a scroll view's and a page list's (`ViewProps::screen_order`) as they are on screen (`NshView::reading_children`, through `GtkAccessible`'s first child and next sibling: the widgets keep their order, which is their paint order) |
| Environment | `system.rs` | Color scheme: the XDG settings portal's (`org.freedesktop.appearance color-scheme`, live), whatever the app forces (`nsh.json` `"appearance"`, `setColorScheme`: the core resolves it, `system::dark` for what the backend draws); hosted GTK widgets, dialogs and the root's background follow it, and a packaged app's window opens in it (`nsh/app.json`). The locale (`Intl`) from `LC_ALL` / `LC_TIME` / `LC_NUMERIC` / `LC_MESSAGES` / `LANG`, else GLib's language names. The preferred languages (`localeSettings()`'s `languages`): GLib's language names, most preferred first (`LANGUAGE`, else `LC_ALL` / `LC_MESSAGES` / `LANG`, with their fallbacks). The regional preferences (`localeSettings()`'s `hourCycle` and the like): the regions of the POSIX locales (`LC_TIME`'s times and weeks, `LC_MEASUREMENT`'s units; `LocaleSettings::parse`), with GNOME's `clock-format` (`org.gnome.desktop.interface`, where the schema is installed; live) over the hour cycle. Font scale from `gtk-xft-dpi`, reduce motion from `gtk-enable-animations`, the surface's (fractional) scale, GTK's text direction, AT-SPI's `ScreenReaderEnabled`; `platform.os` `"linux"`, idiom `desktop`, OS version the kernel's major.minor; safe area and keyboard height 0. The app's state (`lifecycle()`) from GDK's toplevel states, followed on the map and unmap of the root and of the app's own windows and on their toplevels' `state`: `background` while neither the surface's window nor one of the app's own windows is shown (the host's window never shows under the desktop window model; a window unmapped, `MINIMIZED`, or `SUSPENDED`: on another workspace or covered, where the compositor reports it), `active` while one of the app's windows is `FOCUSED`, `inactive` otherwise; in a standalone app (`run_app`), `background` too once the session may end, and the app stops as on quitting when it ends (`session.rs`: the session manager's `query-end` and the application's `shutdown`, and `SIGTERM`, handled on the main loop, which quits the app; the waits are bounded). The time zone (`localeSettings()`'s `timeZone`): the zone `TZ` names when it names one (`GMT`, `Europe/Berlin`; a POSIX rule such as `JST-9` names none: `TimeZone::posix`), which the process's local times follow, else `timedated`'s (`org.freedesktop.timedate1` `Timezone` on the system bus, live from its property changes), else the zone `/etc/localtime` links to, else `/etc/timezone`. The wake count (`wakeCount()`): one more when `logind` reports the end of a sleep (`org.freedesktop.login1.Manager`'s `PrepareForSleep` with `false` on the system bus). |
| Opening URLs | `system.rs`, `app.rs` | `GtkUriLauncher`: the desktop portal in a sandbox, else the handler GIO finds in the `applications` directories under `XDG_DATA_DIRS`. A standalone app (`run_app`) whose launcher passed no `XDG_DATA_DIRS`, or an empty one, gets what a desktop session sets before GTK starts: the XDG Base Directory specification's default (`/usr/local/share:/usr/share`) with the Flatpak and Snap export directories that exist, so the handlers those install are found; a value the launcher passed stays as it is |
| Window chrome (`nsh/desktop`) | `chrome.rs` | Title from the `title` attribute; the hidden title bar hides the window's header (the owner's `titlebar` or GTK's own `default-decoration` header bar), so GTK's client-side decorations keep their shadows and resize edges without the window being mapped again; a window the window manager decorates (X11, Wayland compositors that prefer server-side decorations, such as Hyprland) gets an empty, hidden `set_titlebar` box instead, which GTK can only apply by mapping the window again (`chrome::set_titlebar`, which keeps the size sway tiled it at), with `gtk::WindowControls` for both ends over the app in the `AppView`'s overlay (the desktop's `gtk-decoration-layout`), their measured widths and the header's height (46 pt at least) reported as the environment's `title_bar` (0 in full screen). A primary drag on a `windowDrag` view moves the window (`gdk::Toplevel::begin_move`); a click reaches the app only if its original view remains under the pointer and draggable. Replacing the app cancels the pending press. A double press follows `gtk-titlebar-double-click`, a secondary press opens the window menu. The application menu is a `gio::Menu` (separators split sections; checkable items are stateful actions) with its actions in a group on the window (`nsh.item-N`), shown in a `gtk::PopoverMenuBar` above the app (`AppView::widget` is a box holding it and the overlay) unless the title bar is hidden or in full screen; its shortcuts are a capture-phase `gtk::ShortcutController` on the window, which GTK runs before the keymap's (each gives way to a `keymap` binding of the same keystroke that fires: `keymap::claims`; the editing roles' stay the text field's, and run as the focused field's `clipboard.*` / `selection.select-all` / `text.undo` / `text.redo` actions). Context menus are `gtk::PopoverMenu`s parented to the root, which presents its popovers on every allocation (else they keep the size of their first frame and scroll); they are made `NESTED` (`from_model_full`), so a submenu opens beside its item on hover as a menu of its own rather than sliding in as a page that needs a click. Every `popover.menu` (context menus and the menu bar's) is styled by a second application-priority style sheet made from the app's design tokens (`menu_style.rs`: `popover`, `popover-foreground`, `accent`, `accent-foreground`, `muted-foreground`, `border`, the default theme's where the app has none; light values everywhere, dark ones under `.nsh-dark`, which the root and the menu bar's slot carry), reloaded on `Command::Tokens`: gpui-base's popover and menu look (8 px corners, 4 px padding, 28 px rows of 6 px corners, 13 px text), with the submenu arrow, check and radio drawn by the sheet (box sides turned 45°, a round box) instead of the icon theme's. **A menu item's `icon` does not show**: `chrome.rs` sets the `gio::MenuItem`'s `icon` attribute (a lazy `GIcon`: bytes, a file or a URL, so nothing loads), but `GtkModelButton::update_visibility` shows its image only with `iconic` or without text (`has_icon && (iconic || !has_text)`, the same in GTK 4.14 and `main`), which is GTK's convention for menus; showing one would take `custom` children (`gtk::PopoverMenu::add_child`) for such items, with the look, focus and accelerators a model button gives for free |
| Windows (`nsh/desktop`) | `window.rs` | Every window renders from the app's one engine: a window of the app's own (`<Window>`, `Window.open`) is a dialog root shown in a `gtk::Window` of its own, which shows once its first frame is mounted; the dialogs and popups opened in it show in it, with focus, Tab, Escape and the mouse's back button scoped to that window, the app's shortcuts work in it as in every other window, and its views reach the screen reader under it. Kinds arrive as resolved attributes: dialogs and panels are transient for their parent (`modal` makes the parent modal), popups and overlays undecorated, overlays let the pointer through with an empty input region, and a `pointerEvents: "box-none"` window with an input region of the rectangles where its views take the pointer (`input::pointer_rects`, kept next to the picking it follows; `window::pass_pointer`, given once GTK has laid the window out); a host's window the app is embedded in is left as it is. Attributes map to GTK where it has an API (title, frame, minimum size, resizable, deletable, a header bar whose decoration layout leaves out the buttons not allowed, hidden title bars with `gtk::WindowControls` over the app, transparency and the shadow as CSS classes); the policies (`closeOnPress`, `closeOnEscape`, `closeOnBlur`) are answered on the main thread; state is reported per window (the host surface's in the app-root environment, a resize once it settles) and the displays are GDK's monitors. `windowDrag`, `windowControl` and `windowResize` views are hit-tested in `input.rs`. Progress and attention go to the app's launcher entry where a dock listens. GTK 4 places windows itself and has no levels, taskbar or workspace hints, largest size or aspect ratio: those attributes and requests are left as they are, and a window's bounds start at the origin. nsh.json `window` supplies launch defaults for the first app window; with `restoreBounds` it opens at the size and in the mode the engine kept. `defaultVisible` is ignored with a build warning: the app host is never presented. A development host presents the app's windows as they open; an error still reports through the app (`dev.rs`). The legacy `MainWindow` state on the hidden host remains for app-root environment reads and is 待平台验证. |
| Overlays beyond the window (`Popover`, menus, a select's list, tooltips) | `popup.rs` | While the display is composited (`is_composited`, followed through `system::sync_composited`: an X server without a compositing manager cannot show the clear shadow, so overlays stay in the window), each root view is given the size of its window's monitor (`set_root_overlay_room`) after each batch: a Wayland client knows neither where its window is nor the work area, so the core lays the overlays out in that room and puts each on its side of its anchor as if nothing were in the way, marked `ViewProps::beyond_root` with its anchor and side. Each such overlay gets a `gtk::Popover` parented to its root view (a `gtk::Native`, which picking and a `box-none` window's input region pass over: the overlay's view takes the press) (not `autohide`: no grab, and the window keeps the keyboard; its theme taken off by `POPUP_CSS`) pointing at the anchor on that side, the gap and the alignment as the core placed it. The room round the overlay's frame where its own shadow is drawn is the popover's shadow to GTK and the compositor (a see-through `box-shadow` of that size on the popover's contents, `popup::shadow_class`), so the compositor places, flips and slides the frame, not the shadow: before T-15105 a menu whose shadow reached past the screen's edge slid in by it, off its trigger's start (`popup::layout`: the gap is in the pointing rectangle so a flipped popup keeps it); the compositor flips or slides it, and on the popup surface's `layout` where it went (`gdk::Popup` position and rect anchor) goes back to the core (`set_overlay_placed`), which moves the overlay's frame there and reports `onPosition`. With it goes the size the popup is shown at: a compositor shrinks a popup the screen has no room for (`resize_x`, `resize_y`), and the core then lays the overlay out in that room and tells it as `available` (a select's list scrolls within it); `PopupPainter`'s minimum is 0 so GTK keeps a popover the compositor shrank instead of taking it down. The overlay's view stays a child of its root view at that frame (picking, focus, keys and accessibility unchanged): the root's snapshot records its render node aside (`popup::capture`) instead of drawing it, and the popover's `PopupPainter` draws it with its shadows. The popup's input region is the overlay's frame, so presses on the shadow reach what is below; its events go to the root view's input at the same point (`input::popup_event`, `popup::root_point`). The window losing the focus is a press beyond its root view. A compositor may take the popups down as that happens (sway does, for another window or workspace), which closes no overlay: those still open show again as the window gets the focus back (`popup::watch_focus`). A popup is visible only from its window's first frame after it maps until it unmaps (`popup::watch`), and GTK's own menus open the same way (`popup::popup_menu`: at once closed in a hidden window) and close as their window unmaps (`popup::close_menus`): GTK maps a popover by waiting for the compositor to place it, and sway never answers for a popup of a window it does not show yet, which blocked the app when a window was shown again with one open or opened while hidden. Hosted GTK widgets inside such an overlay are drawn but take no pointer events on the popup. |
| App links and files (nsh.json `schemes`, `fileTypes`) | `links.rs`, `desktop_file.rs` | The app's desktop entry, `$XDG_DATA_HOME/applications/<app id>.desktop`, checked as the app starts. NSH writes its own (marked as NSH's) where there is none and keeps it current; an entry an installer wrote for this executable keeps every line but gets the MIME types and URL field code it lacks; the hidden entry of a `nsh run` that was killed (`X-NSH-Development`; a run removes its own as it ends) is removed by any other executable of the app, since it hides the installed one, and a development run leaves the entry NSH wrote for an installed copy alone; an entry for another executable is left alone (the copies share the application id, so links still reach the running one). Changes are written whole to a temporary file renamed into place. A scheme becomes the app's by default only where no application handles it yet. The merge is a pure function with unit tests |
| Login item (`Application.launchAtLogin()`, `setLaunchAtLogin`) | `login_item.rs`, `desktop_file.rs` | An XDG autostart entry, `$XDG_CONFIG_HOME/autostart/<app id>.desktop` (`glib::user_config_dir`), written whole to a temporary file renamed into place, its `Exec` quoted and escaped as the Desktop Entry specification says (a space or tab at either end of a value as `\s` or `\t`, since readers trim a line's ASCII white space); `Exec`'s program and `TryExec` name this executable, the one the app started from (`nsh_core::restart::program_path`, taken as the backend is made at the app's start: after an update or a package manager replaced the app, the path it starts from, where the process' own reads `(deleted)`), so an entry where either names another (or is missing) reads as disabled and stays on disabling. The entry is the setting: `Hidden=true` or `X-GNOME-Autostart-enabled=false` (what the desktops' settings write) read as disabled, a key given twice as its last (GLib's rule), and enabling writes the entry on again; an entry that is not UTF-8 reads lossily, so enabling replaces it. In a Flatpak (`/.flatpak-info`) or Snap sandbox (the executable below `$SNAP`, which programs a snap starts inherit) the status is `unavailable`. `AppView::load` gives the engine the backend only in `run_app`'s own view (not one embedded beside it) with `AppOptions::login_item`, which `nsh-linux-app` sets unless `NSH_APP_DIR` |
| Clipboard | `system.rs` | The display's `GdkClipboard`; reads are asynchronous (another app's text), `hasText` only looks at the formats on offer |
| Networking | `nsh_engine::net` | ureq (rustls, the system trust store), one thread per request, streaming both ways; only connecting and the response head have deadlines |
| Dev | `dev.rs` | The dev server client on its own thread; status line and error overlay above the surface; Ctrl+R reloads the latest build |

## File drop destinations

Views listening to `onFileDrop` install a root `GtkDropTarget` for `GdkFileList`
and a private `text/x-moz-url` boxed type (`GdkFileList` first; never `text/plain`)
while at least one enabled destination is mounted. The controller negotiates
Copy, uses NSH hit testing to choose the closest destination within its modal,
and emits entry/leave as that destination changes. Entry carries the preloaded file URLs;
`notify::value` finishes a pending entry even while the pointer is stationary. Leave and
reset discard the pending position, and notifications from a removed controller are ignored.
Dropped `GFile`s whose URI passes `nsh_core::platform::web_link` go to `links`;
other `GFile`s with absolute local paths (including GVfs FUSE mounts) are delivered as
file URLs in `uris`, preserving filename escaping, with the drop point in the window's
coordinates (`pagePosition`, `EventPayload::FileDropAt`). Browser anchor drags that offer
only `text/x-moz-url` (UTF-16 `url\ntitle`, as Chromium sends on X11 and Wayland) are
decoded by the registered deserializer and classified through `web_link` into `links`;
other schemes are dropped. Drags with links send `EventPayload::FileContents` on entry
and drop (carrying any local `uris` beside `links`), while local-file-only drags keep
`FileDrop` / `FileDropAt` and a preloaded drag with neither local files nor web links is
refused. GTK takes no picture data or file promises, so an image dragged out of a browser
arrives as its link (`links`) rather than as a file there. Removing the last destination
removes the controller; disabling or deleting the current target clears its drag state.
The implementation lives in `file_drop.rs`.

## Keyboard

A key goes through the window's controllers in GTK's order: capture from the window down to the focus widget, then
bubble back up. What NSH adds:

- **Window shortcuts** (`app.rs`, standalone apps only, not an embedded `AppView`): Ctrl+Q quits (as the `quit`
  role and `Application.quit()` do: the windows close, then the application's run ends; while the app listens to
  `quitRequest`, Ctrl+Q and the `quit` role report a quit request to it instead (`chrome::ask_quit`); `Application.restart()` takes
  the same path, then `run_app` starts the program again once the process has exited, `nsh_core::restart`; a development host, feature `dev`, only quits), Ctrl+W closes the
  window (GtkWindow's `window.close`, a bubble-phase shortcut of the window rather than an application accelerator,
  which would run before everything: the app may bind Ctrl+W), F11 toggles full screen, as GNOME apps do; the dev host's Ctrl+R (`dev.rs`) is a
  global-scope `gtk::ShortcutController`. Application accelerators and shortcut triggers also match the key of the
  layout's Latin group, so they work under Cyrillic or Greek layouts.
- **In a field** (`text_input.rs`), GTK's own bindings edit: Ctrl+arrows, Ctrl+Backspace / Delete, Home / End and their
  Shift variants, Ctrl+A / X / C / V, Ctrl+Z / Ctrl+Shift+Z (a secure field refuses cut and copy; `maxLength`
  clips pasted text in `insert-text`). The editors' capture-phase key controller reports Backspace in an empty input
  and Escape, and takes return in a multiline input whose `InputConfig::submit()` is not `Newline`: a plain return or
  Ctrl+Return submits, Shift+Return and Alt+Return reach the text view and insert a line break. That return goes to
  the input method first (`TextView::im_context_filter_keypress`): one that commits a composition submits nothing. A
  single line submits from `gtk::Text`'s `activate`, which GTK emits only after the input method passed on the return.
  An editor given up (its input unmounted, or `multiline` changed) is taken off its input method: the Fcitx and IBus
  modules hold their client widget, which would keep it alive.
- **At the window**, keys nothing focused used: going back (`navigation::key_pressed`: Escape, which cancels an active
  composition first, then leaves a focused field unless the field is in the newest dialog, which then goes back (a
  stack in it pops, else it gets `onRequestClose`, `"cancel"`), as native dialogs close on the first Escape, or the
  window enables `closeOnEscape`, in which case it goes back or closes the window; Alt+Left and the Back key, also from a field, which does not use them), scrolling (`scroll.rs`, not
  while a field has the focus) and the mouse's back button. A selectable text with a selection takes Ctrl+A / Ctrl+C
  / Escape (`text.rs`), and so does a selectable view with one (`selectable_view.rs`, above); without one Escape goes on.
- **The app's shortcuts** (`nsh`'s `keymap`, `keymap.rs`): the mounted table becomes a global-scope, capture-phase
  `gtk::ShortcutController` on the root, which the window runs before the focus widget and its own capture
  controllers (in the bubble phase a field would take Ctrl+A or Ctrl+Return first); one `gtk::Shortcut` per binding
  (newest first, a `<Control><Shift>p` trigger, which GTK also matches on the Latin group's keys; a shifted key other
  than a letter is named by the keyval Shift types on the display's layout, `shift+/` as `<Shift>question`, since
  GTK compares the event's keyval); its action fires only where the binding may (the
  focus in another surface: never; in a text widget or hosted widget: only bindings `in_text`), reports the root's
  `KeyCommand` and stops the key, else lets GTK go on. The window key path dispatches application-menu shortcuts
  (`chrome.rs`) after app bindings and a custom view's capture decision, before native defaults. Exact layout
  matches precede Latin-group fallbacks. Ctrl+Q, Alt+F4 and F11 cannot be bound; built with `dev`,
  Ctrl+R gets no shortcut (the dev host reloads). In a field, the key a binding takes goes to the field's input method
  first (`text_input::input_method_takes`): one that composes in a window of its own shows the field nothing, and its
  keys are not the app's. That it reports a key as taken is not enough: GTK's own input method commits every letter
  itself, and the Fcitx and IBus modules hand it what theirs leave. A key that is only typed as its own character runs
  the binding, and the character is kept from the field; in a masked field it is typed and the binding does not run.
  GDK does not mark auto-repeats: a binding without `repeat` fires once until the window's capture-phase key
  controller sees a release.
- **Focus**: Tab / Shift+Tab is GTK's, in screen order (GTK sorts a container's children by position). While an overlay
  with a place in the Tab order shows (`ViewProps::tab_after`: a popover's content follows its trigger; a tooltip has one too),
  `key_focus::tab_through_overlays` walks the views itself, in the same screen order but for the overlay. Hidden screens
  are not child visible, and the views under the newest dialog cannot take the focus. Closing or releasing a dialog
  restores the prior keyboard focus inside its window when no other control has taken it and no newer modal remains
  above it; editor and rich-editor caret sinks reject pointer targeting (`can_target == false`) but still regain
  keyboard focus, while hidden, zero-sized, disabled, dying or detached targets remain unfocused. A batch that hides
  or disables a view around the focused one takes the focus from it as it ends (`key_focus::release_hidden_focus`), as
  on macOS and Windows; a text selection keeps its focus in a disabled region and ends in a hidden one. Tab passes by
  a stop, a field and a hosted widget at no size, which is how `display: none` lays them out. A removed view takes
  the focus inside it away at once (`input::removed`), as a removed DOM element does, instead of GTK handing it to the
  next field. Alerts (`system.rs`) move it between their own buttons. Return and Space press the focused stop on
  key-down, once per press: their auto-repeats in the same window are consumed until the release, even when the
  press moved the focus.

`onKeyPress` reports what UIKit's does: the typed text (`"Enter"` for a line break), `"Backspace"` for a deletion (in
an empty input too), and `"Escape"`, as on macOS. Pasted and undone text, and the deletion of a selection typed over,
report nothing: the key being handled is kept until the main loop is idle, and `paste-clipboard` marks the paste.

### Custom Rust views

`keyboard.rs` adds hardware key notifications to the existing focus path in `key_focus.rs`.
An app-rendered view can observe the source's logical key, its physical code, repeats and releases through
`Interactive::on_key_down` and `on_key_up`. These are asynchronous observations; `capture_keys` mounts a reactive
`KeyCapture` rule so GTK can consume a key without waiting for the engine. An unfocused window uses its app
content's root for listener and capture lookup, following the logical tree. Omitting the rule on a retained view
restores `KeyCapture::None`.

The logical key comes from GDK's keyval, so Shift's case (`"K"`) and a non-US layout's character are reported as the
source gives them. Enter, arrows and common media, volume and browser keys use UI Events spellings
(`"Enter"`, `"ArrowLeft"`, `"MediaPlayPause"`, `"AudioVolumeUp"`, `"BrowserBack"`). `KeyEvent::timestamp` is GDK's
event time, a `u32` of milliseconds, unwrapped as the pointer's touch times are (`input::event_time`): the first
near GLib's monotonic clock, each later one counted on from the last, so it keeps counting past the wrap after
49.7 days. `KeyEvent::code` is the
DOM `KeyboardEvent.code` of GDK's hardware keycode: the key's physical place by the XKB keycode (the X11 keycode,
the evdev code plus 8 on Wayland), so the A key is `"KeyA"` on an AZERTY or Cyrillic layout even though it types `q`
or `ф` there, keypad keys keep `"Numpad1"` / `"NumpadEnter"`, and the sides are `"ShiftLeft"` / `"ShiftRight"` and
`"ControlLeft"` / `"ControlRight"`. A keycode with no DOM code (a synthetic event's 0, a device's own key) is `""`;
the code is never inferred from the character the keyval types. NumLock and other private layout
selectors survive the GTK boundary; only Shift and CapsLock are removed to find the key a capture names.

Capture rules are matched against the canonical shortcut `Keystroke` that `nsh/keymap` already parses (`"ctrl+k"`,
`"shift+1"`), from the key the event's keycode types without Shift, on its layout group or another group's Latin
key as the shortcut controller matches one. The raw logical key string is never parsed as a shortcut syntax in the
adapter. `All` takes a key whose layout names no shortcut key; no rule at all is the fast path.

Eligible app shortcuts run first, including their window, repeat and pass-through rules. The raw key path follows,
then existing native defaults. A captured Tab never arms traversal. `default_prevented` is the decision the GTK
capture phase made for this transition; the listener runs later, on the app's frame, so it reports that decision
and cannot veto a key whose default already ran or is about to run. Notifications are focus-scoped and use the
mounted rule when each phase arrives: `KeyDown` and `KeyUp` reach listening, enabled ancestors within the native
window, and a release goes to the view focused when the source reports it, even if another view (or a popup) heard
the press. Keyboard ancestry follows the internal `ViewProps::key_parent` routing override when a portaled
`Overlay` sets it, not the native `Insert` parent the core placed it under; interest and capture both use that
logical parent, while focus, hit testing and layout keep the native one. No original down target is retained, a
focus move is no release, and a window deactivation clears held state without emitting a synthetic key up. Native
menu popovers observe releases while holding GTK's keyboard grab,
reporting them to the focused view without reporting popup presses as view input. Native inputs, web views, native
components and videos own their keys: a capture around them does not intercept their editing. Ordinary views with
no raw listener or capture keep the existing fast path.

The API belongs to Rust UI sets, with Linux and Linux-desktop headless providers. The headless simulator reports the
logical key its generated stroke names (no fabricated code or repeat) on the simulated backends
whose raw path delivers input, and a focused native input owns its keys. The shared cross-platform `onWheel` API
and its `deltaMode` payload stay in `ops.rs`; the headless wheel path uses `input::wheel_listener` and
`input::scroll_target`, so an observer on or outside a scroll view hears the wheel while that scroll view still
scrolls.

## Checking a change: `nsh test --target linux`

The development host takes the steps of `nsh/test` tests (`docs/dev/tooling.md`, "On a real platform"): `agent.rs`
implements `nsh_testing::agent::Native`, each call on the GTK main thread (`MainContext::invoke`), with the input
`synth.rs` makes. GTK 4 cannot be handed a made-up event, so the input goes through the handlers real input reaches:

- a press is the mouse's down and up at the view's middle through `input::simulate` (after a hover), and a release on
  a hosted widget (a text field) focuses it, as a real click would;
- keys (typing, `keyboard.press`, `keyboard.down` / `up`, Return, Backspace, select all) take one of two paths:
  - **under X11** (Xvfb, Xorg, Xwayland: GDK's display is a `GdkX11Display` and the server has XTest), they are real
    key events (`xtest.rs`): the window gets the X input focus, and `XTestFakeKeyEvent` presses and releases the
    keys on GDK's own connection, so GTK's whole key path runs on them as on a keyboard's: the window's shortcut
    controllers (the app's `nsh/keymap` shortcuts, the menu bar's), the focused widget's key bindings (Tab, arrows,
    Shift+arrows, Ctrl+A) and the input method. A character needing Shift is typed with it; one the layout cannot
    type with just Shift (including AltGr or another group) is put on a spare keycode first
    (`XChangeKeyboardMapping`, as `xdotool` does), restored after GTK handles
    it. `keyboard.down` holds modifier keys down for real too, and individual strokes leave them held until
    `keyboard.up`, so the keys typed meanwhile carry them. libX11 and libXtst are loaded when the
    agent first types (`dlopen`) and GDK's X11 functions looked up in the loaded GTK, so no X11 libraries are linked.
    Loading them moves the X pointer to the screen's corner: Xvfb starts it in the middle, over the window, and the
    view under it would take its hover back whenever a key comes (an open list's highlight), while the agent's
    pointer is simulated. The press that focuses a field keeps its text unselected
    (`grab_focus_without_selecting`), as a click does, so real keys typed next do not replace it;
  - **elsewhere** (Wayland, a GTK without the X11 backend, a server without XTest), they are the widgets' signals:
    typing inserts each character into the focused `GtkText` / `GtkTextView` at its caret (`insert_text`, so the
    field's checks see each one), Return activates a line (a new line in an area), Backspace emits `backspace`,
    select all selects the field's text, a keystroke goes to the app's shortcuts (`keymap::press`) and Escape or
    Left to going back; other keys do nothing;
- a scroll is smooth wheel events of at most 20 points, a frame apart;
- the agent's pointer is the test window's only one (as on macOS): while a test model is set (`Surface::testing`),
  the root's capture-phase controller stops every real pointer event (motion, buttons, crossings, wheels, touchpad
  gestures, touches: `input::real_pointer`) before nsh or a hosted widget sees it, and the motion controller's leave is
  ignored, so the user's mouse moving over the window or resting on it never changes what a test hovers or presses;
  `input::simulate` records where the agent's pointer is (`last_pointer`), and the keyboard scrolls the view under it,
  not under the real one. Keys still reach the app;
- back is Escape (`navigation::key_pressed` / `window::press_key`), twice when a field has the focus in a window
  without `closeOnEscape` and the first leaves it (not when it goes to the dialog the field is in);
- a dialog's button is the `GtkButton` with that label, clicked; closing it without one is its dismissal (a click
  outside the card);
- a screenshot renders the window's content offscreen at its scale after the next frame is painted
  (`GtkWidgetPaintable`), whatever covers the window; the appearance is the portal's, simulated; the size is the
  window's default size.

`nsh test --target linux` runs the host with `--background` unless `--foreground` (`AppOptions::background`) where
someone may type on the display: the windows show without taking the focus, the window the app or a press activates
acts as the active one for the app (its `focused` state, `closeOnBlur`, the window the agent's keys go to), and the
agent's keys take the widgets' signals above. A test of keys only real key events reach (Tab, the arrows, an input
method) runs with `--foreground` on such a display. On a virtual display nobody types on (Xvfb, as in CI) the app
runs as in the foreground, with real key events. The code is in `window.rs` ("Running in the background").

`dev.rs` hands the model to the surface on the server's test session (idle sources keep their order, so it comes
before the first bundle). `--headless` runs them on a virtual display the CLI starts (`nsh-cli/src/headless.rs`
`VirtualDisplay`: Xvfb on a display number it picks itself, with a cookie of the run's own, ended with the run), with
or without a desktop, so a machine without a display needs nothing around the command but Xvfb:

```sh
./target/debug/nsh test examples/gallery --target linux --headless
echo 'await app.screenshot("a.png"); await app.press("label:Navigation"); await app.screenshot("b.png")' \
  | xvfb-run -a ./target/debug/nsh test examples/gallery/App.tsx --target linux   # steps from stdin
```

To check that the real pointer stays out of a test, sweep it over the virtual screen with XTest while a test waits
with a menu of the menu bar open (`role:button[Menu]`, `File`, `app.wait(15000)`, then expect `New document` and no
`Undo`): it passes; before, the sweep opened other menus or kept the demo from opening.

For the agent's keys to be real key events, the host has to run on the X server: `xvfb-run` sets `DISPLAY` but
keeps `WAYLAND_DISPLAY`, and on a Wayland desktop GTK would open the window there (with the signals' keys, and
presses that miss). Leave it out there:

```sh
env -u WAYLAND_DISPLAY GDK_BACKEND=x11 xvfb-run -a -s '-screen 0 1280x1024x24' ./target/debug/nsh test examples/gallery --target linux
```

To drive the host by hand with real input, run it under Xvfb with the X11 backend and use `xdotool` (a window
manager such as openbox makes full screen work):

```sh
Xvfb :77 & export DISPLAY=:77 GDK_BACKEND=x11
./target/debug/nsh-linux-host --bundle out/bundle.qbc & sleep 2
W=$(xdotool search --pid $! | tail -1)
xdotool mousemove --window $W 100 30 click 1; xdotool type --window $W "hi"; xdotool key --window $W shift+Return
```

Without `--bundle` the host connects to the dev server on this machine (`--dev-server ws://…/ws` names another);
`--trace` logs per-commit timings; `--fps` shows the performance monitor and logs its readings once a second (below); `--data-dir <dir>` keeps the apps' data there (`nsh test` gives each app a fresh
one); `--app-id <id>` (which `nsh run` passes from `nsh.json`, as on the macOS,
Windows and GPUI hosts) names the GTK application and the directory of its web view data (the app's storage follows the id
the bundle carries). GTK Inspector (`GTK_DEBUG=interactive`) shows the widget tree, with each view's
`testID` as its name.

## Performance: `--fps`, the renderer

`nsh-linux-host --fps` (`nsh run --target linux --fps`, `nsh test --target linux --fps`; `AppOptions::fps`, `NSH_FPS=1`, the app's `setFpsEnabled`) logs one
`nsh::fps` line a second (`fps.rs`, on `nsh_engine::perf::PerfMonitor`): frames GTK drew over the display's rate,
the main thread's time per drawn frame (from the frame clock's `before-paint` to `after-paint`, and the drains of
batches since the frame before; one inside the frame, the answer to input or a resize's layout, counts once) and its
phases (`update`, `layout`, `paint`, and within `paint` NSH's `snapshot` and the canvases' rasterizing), batches
applied per drain, the engine's commits (JS and core time, mount items), its busy share, the process' CPU and resident memory,
and what the app holds (JS heap and objects, nodes).
A panel at the top right, which takes only the clicks on itself, also shows the frame rate over the display's rate, two rows of readings
(frame time and p95, JS and core time per commit, in ms; CPU, resident memory, the JS heap and the nodes alive) over
the latest 120 frame costs as a curve along its bottom edge (newest at the right; frames within the refresh budget
stay under the text, slow ones rise into it in amber). A click on
the panel collapses it to a pill of the frame rate and the process' CPU, and a click on the pill expands it again (per window, for the session). It redraws twice a
second while mapped; disabling the monitor removes the panel and timer as well as stopping measurement.
`examples/gallery/tools/perf.py` runs the gallery under it, idle and scrolling on every demo, and prints a table.

GSK's Vulkan renderer (GTK's default since 4.16) costs the main thread several times what its GL renderer does under
NVIDIA's driver (gallery Animations, 1896×1030 at 120 Hz: ~9.5 ms of `paint` per frame and 73% CPU at 75 fps, against
~1 ms and 14% at 120 fps): `run_app` sets `GSK_RENDERER=ngl` there (`/proc/driver/nvidia/version` exists) unless the
environment chooses one. Memory, release, at rest after 3 s: a GTK 4 window of one label takes ~130–160 MB resident
on this desktop (GTK, Mesa / NVIDIA libraries shared with other processes), ~60 MB of it private under Vulkan or GL;
NSH's Rust template app is ~49 MB private (USS), the TSX counter ~79 MB. `GSK_RENDERER=cairo` halves the private
memory (~28 MB for the Rust app) at a much higher CPU cost for animated content.

## Not implemented, or different

- **Web views** (with the `webview` feature): the `webview` capability also applies to the navigations of frames (an
  `iframe` of a host that is not granted stays empty), as WebKitGTK's `decide-policy` does not say which frame a
  navigation is for; iOS and macOS only check the main frame's. A new window (`target="_blank"`, `window.open`) opens
  nothing, as on iOS. Script dialogs (`alert`, `confirm`) are WebKitGTK's own, drawn inside the page (iOS and macOS show
  none). The test agent's presses focus a page but do not click into it (GTK never sees them). Without the
  feature a `WebView` shows a neutral placeholder and ignores its commands.
- **Video**: GTK streams have no playback rate, so `rate` is ignored (warned once); a looping video never ends, so
  `onEnd` only comes for videos that do not loop. Which formats play depends on the installed GStreamer plugins.
  Freeing a stream on Wayland under GTK before 4.24.2 would terminate GTK's own EGL display and stop the window
  drawing, so there a closed video's stream stays paused until the process exits (`closing_ends_gtk_egl`).
- **`mixBlendMode` and `backdropFilter`** are not drawn: they need what lies behind the view, which a widget's snapshot
  does not have (the background color still draws). `borderCurve: "continuous"` draws circular corners.
- **Input accessory views** belong over a software keyboard: never shown.
- **`keyboardShouldPersistTaps`** is ignored: it decides what a tap does while the software keyboard is up, and there is
  none (the keyboard height is 0). On iOS with no software keyboard on screen (a hardware keyboard; Mac Catalyst
  always) it still decides whether a tap in the scroll view ends the field's editing, but the tap also acts at once.
- **Accessibility**: `accessible={true}` grouping (children stay separate elements), app-defined `accessibilityActions`
  and real live regions (emulated by announcements).
  Press listeners and app-drawn window controls expose the parameterless `nsh.activate` action through AT-SPI.
  Presses use the keyboard's event order and payload, stay inside the target window's newest in-surface Nav modal,
  and leave keyboard focus alone. Alerts and action sheets block their NSH host subtree until dismissal. A shown
  native modal managed by the same surface also blocks its direct transient parent. Hidden, disabled, removed,
  GTK-insensitive or untargetable controls cannot activate; GTK sensitivity includes native ancestors and the window.
  GTK queries the private action group's admission live for each AT-SPI request, including retained client objects;
  blocked actions are omitted and stale action indices are rejected. Activation rechecks admission before dispatch
  and before a deferred native window operation. This group is for the AT bridge, not signal-driven `GtkActionable`
  bindings. AT activation invokes a semantic action without reproducing physical input routing: an independent
  window can remain AT-activatable while a GTK window-group grab blocks its pointer and keyboard input. Hosts that
  require those background operations to be unavailable must set GTK sensitivity on the affected widget, container
  or window, or set the NSH accessibility disabled state on each affected action target.
- **No desktop equivalent**: the status bar. `AccessibilityFocus` moves the keyboard focus to a view that takes it (an input); any other view (a text, a heading) leaves the keyboard focus where it is: on GTK 4.18 and later it is reported focused to the screen reader alone (AT-SPI's `focused` state and event) until the keyboard focus moves, on earlier GTK it is read out (`access::focus`).
- **Packaged apps** are a directory and a `.tar.gz` (`embedding.md`); GTK 4, Pango and (with the release runner's
  default `webview` feature) WebKitGTK 6.0 must be installed where they run.

### Programmatic window size

`WindowRef.setBounds` merges supplied dimensions with `gtk::Window::default_size`,
then calls `set_default_size`. GTK applies the request asynchronously, so merging
with the widget allocation would discard earlier partial updates in the same batch.
The window manager controls placement and stacking; resize animation is immediate.

## Screenshot fidelity under Xvfb

The test agent's screenshot is an offscreen rendering of the window's **content**,
not a desktop capture: it omits the window decorations, cursor and anything covering
it. `synth::shot` snapshots `GtkWidgetPaintable` into GSK render nodes and calls
`window.renderer().render_texture`. It uses the same renderer as the visible window,
including NGL (`GskGLRenderer`) or Vulkan (`GskVulkanRenderer`), not a separate Cairo
renderer. `synth::after_paint` waits for the next painted frame before reading the
retained nodes.

### Styles comparison

On 2026-11-07, the gallery at `b36cf29b6` was captured under Xvfb 21.1.25 with
GTK 4.24.1, Mesa 26.2.5 (llvmpipe for NGL, lavapipe for Vulkan), light appearance
and `GDK_SCALE=1`. A temporary diagnostic in `synth::shot` confirmed the actual
renderer type in both runs; merely requesting `GSK_RENDERER=vulkan` is insufficient,
since GTK can warn and fall back when no Vulkan device is available.

For each renderer, `NSH_GALLERY_DEMO=Styles` and `NSH_GALLERY_SECTION` selected
`Progressive blur`, `Shadows and glow`, or `3D transforms`. The app opened on a
manual test clock, called `setViewport(1200, 1000)` and `setColorScheme("light")`,
then saved an agent screenshot. While the same app remained open, `noop visual shot`
captured the Xvfb display. The pointer was outside the window before either capture.
The 5-pixel GTK decoration on each side was removed from the desktop image,
leaving matching 1190 × 990 content images (1,178,100 pixels). No resampling,
registration search, color conversion or tolerance was applied before comparing
8-bit RGB samples.

A changed pixel has at least one unequal channel. MAE is the mean absolute
channel difference on the 0–255 scale. `>1` counts pixels with any channel differing
by more than 1. The figures below cover the **whole content**, including the sidebar;
the linked illustrations crop both images identically for readability, with the
agent screenshot on the left and the window capture on the right.

| Renderer | Section / comparison | Changed pixels | Pixels >1 | MAE | Max channel difference |
| --- | --- | ---: | ---: | ---: | ---: |
| NGL | Progressive blur | 7 | 0 | 0.000002 | 1 |
| NGL | Shadows and glow | 48 | 0 | 0.000016 | 1 |
| NGL | 3D transforms | 2,196 | 1,229 | 0.043830 | 190 |
| Vulkan | Progressive blur | 1 | 0 | 0.0000003 | 1 |
| Vulkan | Shadows and glow | 17 | 0 | 0.000009 | 1 |
| Vulkan | 3D transforms | 2,163 | 1,224 | 0.043265 | 187 |

The 3D demo's native Y-axis sway keeps running between the two captures; a manual
engine clock does not freeze the platform animator. All differences greater than
1 fall inside that moving specimen: NGL's bounding box is `(416, 472)–(529, 549)`,
Vulkan's `(417, 472)–(528, 549)`, in content pixels, inclusive. Excluding only the
perspective tile's stage (`x=279..657`, `y=460..563`) leaves 1,138,684 pixels,
with **zero pixels differing by more than 1** for either renderer (MAE 0.000309
NGL / 0.000301 Vulkan). The flip card, static X-axis tilt, skew and transform-origin
examples remain in that comparison. The sequential captures do not establish
pixel identity for moving content; matching a particular animation frame needs a
separate synchronized capture, not a larger global image tolerance.

Shadows and static transforms have no observed missing effects in the agent
capture. The remaining one-level channel differences are consistent with render-to-texture
versus presentation rounding; this comparison does not identify their exact cause.
No screenshot-path change is warranted by these measurements.

**Progressive blur is absent in both images.** This is a backend limitation,
not an offscreen-capture difference: `decor.rs` does not draw `backdropFilter`
or `mixBlendMode`. A widget snapshot does not expose the already-painted backdrop.
GTK 4.22's copy/paste nodes could support another drawing path, but NSH targets
GTK 4.14 and has no such path. Changing screenshot capture cannot supply a missing
backdrop in the real window. `maskImage` is supported independently; a mask over an
otherwise empty backdrop-filter layer cannot create the missing blur.

### Repeating the comparison

Build `nsh-cli` and `nsh-linux-host`, then use a dedicated Xvfb display, with
`GDK_BACKEND=x11` and `WAYLAND_DISPLAY` empty (an inherited Wayland display can
otherwise put the app on the real desktop). Set `TMPDIR` to a scratch directory
outside the checkout. With Noop's visual tools:

```sh
noop visual start linux-shot 1600x1200
# Set the demo/section and renderer in the command passed to visual run.
noop visual run linux-shot -- env GDK_BACKEND=x11 GDK_SCALE=1 \
  GSK_RENDERER=ngl NSH_GALLERY_DEMO=Styles \
  NSH_GALLERY_SECTION='Shadows and glow' \
  ./target/debug/nsh test examples/gallery/.nsh/capture.test.tsx --target linux -v
# After the test saves offscreen.png, while its app is still open:
noop visual shot linux-shot window.png
noop visual stop linux-shot
```

Create the temporary `examples/gallery/.nsh/capture.test.tsx` before running the
command (the gallery's manifest grants the two environment variables):

```tsx
import { open, test } from "nsh/test";

test("capture", async () => {
  const app = await open("../App.tsx", { clock: {} });
  await app.setViewport(1200, 1000);
  await app.setColorScheme("light");
  await app.waitFor("Shadows and glow");
  await app.screenshot("offscreen.png"); // use an absolute output path
  await new Promise(resolve => setTimeout(resolve, 15000));
});
```

Move the display's real pointer outside the window before taking the images;
`noop visual shot` includes it. Repeat with `GSK_RENDERER=vulkan` and the other
section titles, changing `waitFor` to match. Check for renderer fallback warnings;
for an audit, inspect `window.renderer().type_().name()` in `synth::shot`.
Crop the desktop image to the content bounds **observed for that display**; the
5-pixel inset above is specific to this run's GTK decorations and scale. Compare
raw RGB bytes, counting unequal pixels and absolute per-channel differences. Keep
motion regions separate and record the excluded rectangle explicitly. Stop the
visual session after capture and remove the temporary test file.
