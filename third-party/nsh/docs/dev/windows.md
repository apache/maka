# The Windows backend (Win32, Direct2D)

`crates/nsh-platform-windows` renders NSH apps in Win32 windows: the views are drawn with Direct2D, text is laid out
with DirectWrite. `crates/nsh-windows-host` is its development host (`nsh run --target windows`, the default on
Windows), `crates/nsh-windows-app` the release runner of `nsh package --target windows`. It follows the Linux
backend's design module by module (`docs/dev/linux.md`): one retained view per node, the core lays everything out.
Unlike GTK, NSH draws every view itself (there are no system widgets to host): text fields, alerts and
video controls are NSH's own, drawn with Direct2D and DirectWrite. User-facing page: `website/docs/windows.md`.

**Window model v2:** the main window this page describes is the invisible app host. It is made and never shown:
the windows the app declares with `<Window>` (each a native window of its own) are what shows, and a launch shows no
window until the app opens one. `defaultVisible` and the main window's `show()` no longer apply.

## Building and checking

Windows 10 1809 or later (Windows 11 recommended) and:

- the MSVC toolchain: Visual Studio Build Tools with the "Desktop development with C++" workload (the compiler for
  QuickJS) and the Windows SDK;
- LLVM provides `libclang` for the QuickJS bindings on Windows. bindgen finds LLVM in
  `C:\Program Files\LLVM`. For other installations, set `LIBCLANG_PATH` to LLVM's `bin` directory.

Off Windows the crates are empty (like the other platform crates off their targets), so check them on Windows
(checking `--no-default-features` for `x86_64-pc-windows-msvc` from macOS or Linux skips `cxx_guard.cpp` with a
warning when no MSVC-like C++ compiler is available; default features still need a target C compiler for QuickJS):

```sh
cargo clippy -p nsh-platform-windows -p nsh-windows-host -p nsh-windows-app --all-targets
cargo test -p nsh-platform-windows          # needs no visible window: tests do not show one
cargo build -p nsh-windows-host             # target\debug\nsh-windows-host.exe
```

The keyboard tests process real messages (`TranslateMessage` / `DispatchMessageW` and
`PeekMessageW`) through a window's procedure without showing it; they run in the crate's one test binary:

```sh
cargo test -p nsh-platform-windows keyboard
cargo test -p nsh-platform-windows a_captured_key_is_never_translated
cargo test -p nsh-platform-windows a_binding_consuming_an_untranslated_key_keeps_an_unrelated_character
cargo test -p nsh-platform-windows a_secure_field_keeps_its_typed_keys_from_app_shortcuts
```

CI runs the crate's whole test binary on windows-latest (`.github/workflows/windows.yml`), which includes both;
no extra test binary or Windows-only workflow step is needed.

The stationary-cursor regression opens a window on an interactive desktop. It positions the mouse once and
temporarily captures mouse input on the test thread; a timer then applies cursor style batches and checks
the system cursor without further motion. It releases capture and restores the mouse position and cursor
when it ends, including on failure. Run it separately:

```sh
cargo test -p nsh-platform-windows cursor_style_updates_without_mouse_motion -- --ignored --test-threads=1
```

If rustc or clippy overflows its stack on the `windows` crate (its generated bindings are very large), give it a
bigger one: `RUST_MIN_STACK=268435456` (256 MiB) in the environment.

The Windows binaries are built for the machine itself, so the CLI finds them in `target\<profile>` (not
`target\<triple>\<profile>`) and builds them first in a checkout; `cargo xtask dist` on Windows puts them in
`dist\nsh\runtime\windows\` next to `bin\nsh.exe` (`docs/dev/tooling.md`, `embedding.md`). CI:
`.github/workflows/windows.yml` (windows-latest: clippy with `-D warnings` and tests of the Windows crates, the CLI,
`nsh-dev` and xtask).

Features: `js` (default; JS apps; without it the crate only runs Rust apps and links no QuickJS) and `dev` (the dev
server client, log forwarding, the error overlay: `dev.rs`). The host turns on `dev`, the runner only `js`.

## Architecture

- **One retained view per node.** Each node is an `NshView` (`view.rs`): an `Rc` node with
  its `ViewState` (frame, style, animated values, content), its children in drawing order and a weak parent. A
  surface's window draws its tree with Direct2D into a flip-model swap chain (`render.rs`); NSH content needs
  no child windows. Changing a view (`changed` / `moved`) queues it on its surface and invalidates the window;
  `WM_PAINT` draws once, however many views changed, only where they changed ("Partial frames", below). Only native components that bring a window of their own are child `HWND`s, and they
  sit above everything NSH draws (the "airspace" limit, below), or below it while the window shows a backdrop view; an embedded `AppView` returned from `NativeComponent::window` is the
  exception: its window keeps input and accessibility while its tree stacks in the host's composition.
- **Window composition for web views** (`compose.rs`). A window without web views or composed components has one
  swap chain. The first web view makes a DirectComposition target on the window that layers each web view's visual
  between swap-chain layers of what NSH paints before and after it, so later siblings, dialogs and the dev overlay
  draw above web views, for any number of them. Windows without web views or composed components pay nothing for it;
  the composition lives as long as a web view or a composed component holds it (`Surface::compose`). A registered
  native component may bring a visual of its own the same way (`NativeComponent::composed` / `visual`, `native.rs`):
  content another device draws, such as a swap chain of the app's own. The first frame that draws its view in a
  window asks it for the visual on that window's composition device, and the window draws again with the visual in
  its composition; the composition stacks it in paint order like a web view's page and hands the component its
  `Placement` (transform, size, clip, corner radii, opacity) with `placed` every frame, which the component applies to
  its visual before the window commits. Unlike a child window, it is covered by what NSH draws after it. A web view's
  page and an embedded `AppView`'s tree (both shown through a portal) clip to rounded clipping ancestors as well as
  their own corners, a paired clip visual per ancestor; a component's own visual receives the axis-aligned clip and its
  corners in `placed` and applies them itself.
  An embedded `AppView` behind a component's `window()` uses the same path: a child of an NSH window is
  composition-shown from creation, and when bound to a host component its tree is detached from its own window and nested
  under the panel's portal on the host's composition device, so its web views and composed components stack inside the
  panel (its own app windows stay top-level windows of their own, and backdrop views inside it show no blur: a nested
  tree has no window composition slots to move between); its window remains for focus, IME, UIA and input, and
  its `WM_NCHITTEST` returns `HTTRANSPARENT` where host content drawn after the component covers the point.
  A plain Win32 host's child keeps the HWND swap chain and opaque background it always had. Under a rotated or
  perspective ancestor the visual matrix carries the transform and the window takes the placement's axis-aligned
  bounds, so its input rectangle does not follow the rotation; a flip lays out unmirrored at its AABB size; under a
  non-uniform scale the panel's corner radii (one per corner in `Placement`) follow the x scale.
- **Plugin surfaces** (`plugin_surface.rs`) use a message-only window for engine wakeups and frame pacing.
  Their swap chain and any nested composition layers sit inside a single `Portal` on the displaying window's
  device. The displaying window hit-tests the host tree first and passes local coordinates to the plugin.
  Its focused plugin receives keyboard and IME messages until focus leaves or a modal takes over.
- **Backdrop views** (`backdrop.rs`). `windows={{ backdrop: { material: "blur" } }}` (`WindowsBackdrop::default()`) puts the system's
  blur of what is behind a see-through window under one view: a host backdrop brush (`CreateHostBackdropBrush`, with
  `DWMWA_USE_HOSTBACKDROPBRUSH`), a `Windows.UI.Composition` object that cannot join NSH's DirectComposition tree. A
  window has two composition targets, one below its child windows and one above them, and NSH's tree takes the lower
  one. While a window shows backdrop views, the tree moves to the upper one (`Composition::backdrops_placed`) and a
  `DesktopWindowTarget` in the lower one holds a sprite of the brush per view, under everything NSH draws, clipped to the
  rectangle around its ancestors' clips (so, as with a web view, it can show past an ancestor's rounded corners), rounded
  by its own corners and placed each frame from the view's `Placement`. Continuous or unequal corners use a
  `CompositionPath` backed by the same Direct2D outline as the view. Moving the sprite reuses its path.
  An overlay shown in a popup window (`popup.rs`) gets the same blur in the popup's own composition (`draw_popup` collects
  the placements and `popup_frame` hands them to `backdrops_placed`); a `backdropFilter` there reads the popup's cleared
  transparent pixels, so it blurs nothing (#5557).
  Views are found by drawing them, so such a window draws every frame whole instead of only what changed, and a view
  inside something drawn offscreen (a filter, a blend mode, a content shadow, a projective transform, a shader effect, a
  transition's picture) gets no blur. When the last backdrop view goes, the sprites go and the tree moves back down. It
  takes a transparent window and Windows 11 (build 22000, `system::os_build`); in an opaque window, on an earlier
  Windows, or when the blur cannot be made or placed (logged once and not tried again for that window), the prop draws
  nothing, and the view's own background, border and content draw as always. While the tree is up, child windows (native
  components that bring an `HWND`) sit between the blur and NSH's content. The first backdrop gives the UI thread a
  dispatcher queue (`CreateDispatcherQueueController`, unless it had one) and a compositor, kept until the
  thread's last view closes, so a native component finds that queue there.
- **Drawing a view** (`render::draw_view`): shadows and background (`decor.rs`), the content clipped to the bounds
  (text, image, canvas), the children (clipped to the rounded bounds when the view clips), the items the view hosts
  (`ViewState::natives`: text editors, alerts, overlays, videos — the `Hosted` trait), the scroll
  indicator, then the border, all inside an opacity layer when translucent (bounded by the area the subtree draws in:
  an unbounded layer is a surface as large as the clip around it, often the window; a view that paints only its
  background color fades the color instead, with no layer). A `maskImage` is a layer inside that one whose opacity
  brush is the topmost gradient of the list (`decor::mask_brush`: a gradient brush, or an image brush over a conic
  gradient's bitmap), with the view's box as its geometric mask, so what overflows the box is cut as in CSS. A view's
  content clip is pushed only when it has content
  (text, an image, a canvas). A subtree that draws nothing (no area and nothing outside it, with children that draw
  nothing or are clipped away: a `display: none` subtree, which the core lays out with no size) is left out at its top
  without visiting its views (`draws_nothing`). In the window's pass, a view whose own area (bounds, shadows, outlines,
  hosted items, through its transforms) lies outside what the window and the clips of the views around it leave
  visible, whichever ancestors those are, draws nothing of its own: with its subtree when that stays inside its box
  (it clips or is masked, or has no children), else only its children, each culled the same way, so a long list in a box that does
  not clip draws only its rows in sight. Transforms are CSS-like 4x4 matrices
  (`geom.rs`); affine ones are Direct2D's 3x2 world transform, projective ones (perspective) draw the subtree into an
  offscreen bitmap mapped with `DrawBitmap`'s perspective transform. While a dense subtree undergoes a pure 2D
  translation (`render/motion_cache.rs`, "Motion-scoped subtree cache", below), its interior is cached in a transient `ID2D1Bitmap1` (`D2D1_ALPHA_MODE_IGNORE`
  over an opaque ground so ClearType and fractional HiDPI alignment stay exact) and blitted with `DrawBitmap` until the
  motion settles, a 2-miss child-animation guard bypasses it, or the window hides/trims, keeping idle VRAM at zero.
  Units are points: the device context's DPI is
  the window's (the process is per-monitor DPI aware, v2).
- **One hop per commit.** The engine runs on its own thread (`nsh_engine::Engine`); its sink queues each commit and
  posts one `WM_NSH_WAKE` to the window, and the main thread applies every queued batch in order (`surface.rs`,
  `mount.rs`). The animated values go into the views after those batches (`Surface::write_animations`) and before
  each desktop command in one, which can paint its window before the batch ends (docs/dev/pitfalls.md, "Windows").
  The table of views by node id belongs to the mounter and is shared with the surface (`Rc<Views>`), so
  input and hosted items find views by id while a batch is being applied. Worker threads (image decoding, media
  callbacks, the dev client) run code back on a UI thread with `UiThread::invoke`: each UI thread has a message-only
  dispatcher window of its own, a surface records the `UiThread` it was made on (`Surface::ui_thread`), and work
  started on a UI thread carries that handle to wherever it finishes, so its closure runs where the surface's
  thread-locals are (the surface is found by key in the thread-local map of that thread). The closure waits in a queue
  of the process; the window's message carries nothing, since any process of the session can post it. The process-wide image cache
  returns each load to the thread that asked, and releases a frame's bitmaps on every thread that drew it.
- **Shader device startup.** The first shader layer or navigation shader starts `Renderer::open` off the UI thread.
  The worker wakes the window once, independently of the engine queue and frame ticker. The window visits the live
  shader views, starting only those with work to draw. If a nested message loop finds the view tree borrowed, one
  timer tries again without consuming the device result or starting the frame ticker. Stopping the app discards an
  outstanding open. Until the device is ready, effects show their children and pages and dialogs use their ordinary
  motion. A transition skipped at startup is not replayed.
- **Resizes wait for the layout** (`Surface::resized`, the one place the main thread waits for the engine, as on
  macOS): `WM_SIZE` waits for the layout at the new size (`MountSink::resized`), at most 16 ms, and applies it before
  it draws. An engine that misses the deadline (JS busy, a costly layout) is not waited for again until it reports a
  resize done; the area the window grew by then shows the window's background until the layout arrives.
  A minimized window takes no size (`window::is_minimized`): its client area is its icon's, which is empty under a
  system frame but not in a frameless or transparent window. The app keeps its last layout, and the first frame of the
  restore shows it.
  A window's swap chain never stretches (`DXGI_SCALING_NONE`): DWM shows the window at its new size before that frame
  is presented, and a stretched last frame would move everything by part of a pixel on each step of a resize. The last
  frame stays where it is, and DWM shows the window's redirection surface past it, which `WM_SIZE` fills with the
  window's background before it waits for the layout (`window::fill`; DWM never shows a window swap chain's own
  background color). Growing a normal app window with a custom caption prepares and presents a frame for the
  proposed client size in `WM_SIZING`. For a hidden title bar, NSH subtracts the system frame from the proposed
  outer size. `WM_SIZE` reuses the frame when the actual client size and DPI match. The same is done for a window
  about to maximize, in `WM_WINDOWPOSCHANGING`: every way to maximize sends it, and `WM_NCCALCSIZE` answers the client
  area of the proposed frame. An app that lays out in more than `RESIZE_WAIT` (16 ms) still shows its last layout until
  the new one arrives.
- **Text is typeset on the engine thread** with DirectWrite's shared, free-threaded factory; the final layout is plain
  data (glyph runs recorded through a text renderer of NSH's own), which the main thread only draws and hit-tests
  (`text.rs`).
- **Memory while unseen**: once no window of the thread can be seen (hidden, minimized), `gfx::trim` drops the
  device caches, drops unleased decoded images from the core image budget (`nsh_core::image::budget().clear()`,
  matching macOS and Linux while keeping leased views' decoded pixels), and trims the device; a standalone app
  (`run_app`) also compacts the process heaps and empties its working set (`app::release_process_memory`): a
  minimized app holds about 1 MB of physical memory instead of its whole working set, and what it touches again
  returns from the standby list. An embedded view leaves the process to its host.
- **Frames**: a ticker thread waits for each composition (`DwmFlush`) and posts `WM_NSH_TICK` (one at a time) while
  something animates: native animation values (`animation.rs` over `nsh_core::animation`), JS frame requests,
  transitions and keyframes (`transition.rs`; curves, interpolation and timing in `nsh_core::transition`), scroll
  glides, navigation and alert dialog transitions (`Surface::on_frame` / `Surface::on_frame_at`), GPU views, shaders,
  video frames and image fades (`Surface::on_frame_at` / `Surface::on_draw_frame`).
  The ticker parks when nothing animates. While nothing composes (`DwmFlush` fails: a locked or remote session) it
  posts no ticks and asks the compositor again every 100 ms. Frame clients report what they have left (`Next`: done,
  drawing only, or a deadline), and `Surface::keep_deadline` keeps the earliest deadline (the graph's or a client's;
  batches never wait for a frame, `drain` applies them as they arrive) with one thread timer 50 ms past it: if no
  frame ran since it came due, it runs one, so animations end and report it on time without frames ("Deadlines" in
  docs/dev/animation.md), and pauses the ticker once nothing is left. Drawing-only work (`Next::Frame`: an endless
  animation, a shader, a GPU view, a video, an image fade, a JS frame request) waits for the compositor, and
  `Surface::animating` ignores it once any GPU view or non-animating or compiling shader has its picture so `nsh test`
  steps settle without waiting for continuous drawing. Caret blinking
  and animated GIF / WebP frames use thread timers instead, so they cost no frames.
  When the animation graph and every remaining keyframe client request a rate, the UI thread gives the ticker
  the next slot at the highest requested rate or an earlier finite deadline. The ticker still waits on DWM but
  skips the intervening messages. A new animation, a scroll, a transition, a JS frame request or the FPS monitor
  can take the next composition. See [Frame rate](animation.md).
- **Devices**: one Direct3D 11 device (hardware, else WARP) and its Direct2D device and context per thread
  (`gfx.rs`); a lost device (driver update, GPU reset) is made again and `gfx::generation` tells caches of device
  resources (bitmaps, command lists) to make theirs again. Devices are made with
  `D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS`: NSH draws with a device from the thread that made
  it (video decoding takes Direct3D's multithread lock), and the worker threads drivers otherwise start for each
  device (about 28 on NVIDIA, 15 on AMD) only contend with the UI threads; the driver does its work on the calling
  thread instead, and no call becomes unsafe. Measured against the flag's absence on an NVIDIA laptop (RTX 3050, 4K
  60 Hz), one 1280×800 window: animating lightly, CPU 27% → 12% of a core; redrawing the whole window every frame,
  78% → 53% and the UI thread's frames 1.4 ms shorter at p95; scrolling text, 52% → 40%; playing a video, 17% → 9%;
  44 → 25 threads; frame rates unchanged. With a device per thread on several UI threads the contention grows
  with each: 4 such windows missed 300–500 frames a minute each and recovered fully without the threads, on NVIDIA,
  Intel UHD and AMD Radeon alike. On WARP, which then rasterizes on the calling thread too, 1 and 4 windows improved
  and 8 windows missed about 0.3% more of their frames.
- **The standalone app** (`run_app`, `app.rs`) runs the window and its message loop on a thread of its own
  (`nsh-ui`, 8 MiB of stack for deep trees) and joins it: the devices, font faces and bitmaps cached in that thread's
  thread-locals are released at a plain thread exit. Released by the main thread's thread-local destructors instead,
  they would run inside `ExitProcess`, after the graphics DLLs are gone, and the process would end with a stray exit
  code. A cache that keeps a COM object on the UI thread is emptied in `gfx::release_thread_resources`, which the
  last surface runs before `OleUninitialize`. The UI thread sets per-monitor DPI awareness and `OleInitialize`s (clipboard, drag and drop, WIC). The executables carry a manifest (`windows.manifest`) with the same awareness and the Common-Controls 6.0 dependency, so system dialogs are themed and the awareness holds before any code runs: the development host links it as a `.res` (`build.rs`, MSVC; `/MANIFESTINPUT` would make a libxml2-less `lld-link`, the one `cargo xwin` uses, run `mt.exe`), `nsh package` embeds it in the runner with the resource update API unless the executable has a manifest of its own.
  The app host is made and never shown: the windows the app declares with `<Window>` are what shows, and a launch
  shows no window until the app opens one. nsh.json `window.defaultVisible` is ignored with a build warning. A
  development host opens the app root as the runner does; an error still reports through the app, and a reload
  leaves the open windows as they are. A window that is hidden (one of the app's own before its first show, or
  hidden by the app: a tray app) is not put in a mode, which Windows changes by showing a window (`ShowWindow`,
  `SetWindowPlacement`): the mode asked for (`setMode`, `setPlacement`, `setBounds` out of another mode) is held
  (`window::held_mode`), read as the window's mode in its state, and entered when the window shows
  (`window::show`, `window_state::enter_held_mode`).
- **Embedding**: `AppView` (`app.rs`) is one surface as a window: a child of the embedding app's window, or top-level;
  the host's message loop runs it. `set_ui_sets` serves the UI sets beside the runtime's modules
  (`nsh/base` by default; an app with Rust components of its own passes `nsh_base::registry()` and its sets).

## How each area maps to Windows

| Area | Module | Windows |
|---|---|---|
| Text | `text.rs` | DirectWrite on the engine thread: one `IDWriteTextLayout` per prepared text, re-broken at each width asked for; the final layout's glyph runs are recorded through a custom `IDWriteTextRenderer` and drawn on the main thread with `DrawGlyphRun`, so what was measured is what is drawn. Each pass sets per-monitor `IDWriteRenderingParams` derived from the monitor's ClearType Tuner settings (preserving gamma, contrast, grid-fit mode, and aliased mode when font smoothing is disabled) with `DWRITE_RENDERING_MODE_DEFAULT` at 100% DPI (so fonts follow their `gasp` table and keep small CJK/Latin horizontal strokes on crisp 1 px rows) and `DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC` at HiDPI (> 100%), grayscale antialiasing (ClearType level 0, flat pixel geometry, as Windows 11's title bars and Settings: subpixel ClearType fringes light text on dark backgrounds blue and red) and minimum gamma / contrast floors matching Chromium/Skia, and snaps line origins, baselines and decorations to device pixels under axis-aligned transforms; opaque geometric clip layers (`overflow: hidden` with rounded corners, multi-rect partial frames) initialize from the background with `IGNORE_ALPHA` so text in them is drawn as on the window. Line heights follow Pango's model (each span as tall as its own font; DirectWrite only breaks lines). Color emoji are the COLR layers of `TranslateColorGlyphRun`. Explicit variation selectors (`U+FE0E` / `U+FE0F`) override DirectWrite's default fallback when needed (`U+FE0E` prefers `Segoe UI Symbol` when the span's own non-color font lacks the character and strips COLR layers per cluster so the text's color applies; `U+FE0F` selects `Segoe UI Emoji` while keeping ZWJ sequences in one run), across `Text`, `Canvas`, `Input` placeholders and `AlertDialog` labels. Colors and decorations are read per cluster from the drawn text's spans (a layout is reused for texts that only differ in them). Custom fonts from local TrueType / OpenType asset files register by path (`CreateFontFileReference` + `AddFontResourceExW(FR_PRIVATE)`), while WOFF / WOFF2, embedded / downloaded fonts, `register_font(data)`, and path fallbacks load into an in-memory font collection (`IDWriteInMemoryFontFileLoader` + `AddFontMemResourceEx`). `text/font_set.rs` lists their faces itself, under the family names in the file and with a face per hundred of a variable font's weights: DirectWrite's listing renames families ("Inter Variable" to "Inter Variable Text") and fakes the bold of a variable font without a `STAT` table. `fontVariant` is OpenType features. `selectable` text has a desktop-style range selection (mouse drags, Ctrl+A, Ctrl+C); `fontFamily` lists: the first installed or registered family is the span's primary font, and the remaining installed or registered families form an `IDWriteFontFallback` (each family over all of Unicode). When every non-empty span shares the paragraph base's fallback list, it is chained with the system fallback on the paragraph's `IDWriteTextFormat1`; otherwise the format keeps the system fallback and each span with extra families maps its own characters via `IDWriteFontFallback::MapCharacters` (without appending the system fallback) before styling and variation-selector overrides |
| Decoration | `decor.rs` | Direct2D geometries: shadows (React Native's take the box's shape with a fill, the content's without, as iOS), blurred once into bitmaps cached by what they look like (`decor/cache.rs`); colors; linear and radial gradients as gradient brushes, conic ones drawn into cached bitmaps (`decor/gradient.rs`); inset shadows; borders per side (over the children, as UIKit); outlines; `filter`s as Direct2D effects on the subtree recorded offscreen (`decor/layer.rs`); `mixBlendMode` and `backdropFilter` read the backdrop out of the pass's target |
| Images | `image.rs` | Loaded through the core's shared loader and decoded images (`docs/dev/images.md` "Loading and memory"), decoded at the view's size bucket: WIC (PNG, JPEG, BMP, TIFF, ICO, HEIF / WebP with their codecs; its scaler shrinks opaque formats directly before 32bppPBGRA conversion so codecs such as JPEG downscale natively while alpha and indexed formats convert first to preserve transparent edges, and its flip-rotator applies EXIF orientation), the `image` crate for GIF and WebP (every frame of animations); pixels in the process's image budget, leased by the views showing them; Direct2D bitmaps made when first drawn (counted in the budget then), dropped when `gfx::trim` trims a thread with no visible window and made again lazily on redraw (or after a device loss) and released with their entry; animated GIF / WebP on thread timers at their frame delays (paused while not drawn); blur and tint as effects at draw time |
| Canvas | `canvas.rs` | The recorded drawing replayed into an `ID2D1CommandList` when it changes (vector: sharp at any scale), played back with the view's transform; a drawing whose animated values are read late is two lists, the operations before the first that reads one (`nsh_core::canvas::first_animated`) recorded once and the rest again when a value changes (the tail replays the head's state without painting it; recorded whole when the tail would combine with the head's pixels: a composite operation in effect or set in it, a `clearRect`); the current path kept in canvas' model; shadows through the shadow effect; composite operations through the Composite / Blend effects; conic gradients as thin wedges masked by the shape; text in DirectWrite, the fonts `measureText` uses; `drawImage`'s images through the shared loader (`image::load_bitmap`), an SVG rasterized at the surface's scale (an `OffscreenCanvas`'s: its own) so it stays sharp, its source rectangle and default size in its own points (`CanvasBitmap::scale`). A source-over paint whose current values cannot change a pixel skips its geometry, text layout or bitmap before they are made (zero global alpha, a transparent color or animated color, an empty or degenerate gradient); a shadow keeps a transparent foreground on the regular path, and `clearRect`, clipping, save/restore and other composites are untouched. The drawing's slot dependencies are classified once: a changed slot that cannot move, resize or re-ink geometry (alpha, color, dash offset) draws the cached damaged area, while slot-driven geometry, clips, `clearRect` and composites keep the full scans. `OffscreenCanvas` images (`canvas/offscreen.rs`) replay the same command list into a target bitmap of the UI thread's device and copy it into a CPU-readable one; a Direct3D event query ended after the copy is polled without flushing from a thread timer (`image::after`), so the UI thread keeps drawing frames while the GPU works, and the bitmap is mapped once the query is done (after 5 s it is mapped anyway); the rows come out in one copy when packed, and unpremultiplying and WIC's PNG encoder run on a thread of their own. A side over `GetMaximumBitmapSize`, or a bitmap the device's memory cannot hold (`E_OUTOFMEMORY`, `D2DERR_MAX_TEXTURE_SIZE_EXCEEDED`), answers `RenderFailure::TooLarge` (`ERR_NSH_QUOTA_EXCEEDED`) |
| Shaders | `shader.rs` | `nsh_engine::shader`'s frames as Direct2D bitmaps (`docs/dev/shaders.md`), on textures shared with the shader's Direct3D 12 device where it is on the same adapter (fences signalled after `EndDraw`), else read back: a fill under the content and children, drawn again when its frame comes back (a new layer that leaves it a fill picturing nothing with the same overflow, such as new uniforms, asks for no paint of its own, so each change presents once); an effect, a running transition and the root's screen effect or transition instead of the children, which are drawn into a target bitmap by a context of their own and read back as the shader's content or `sample_to` once a view in them or the whole window changed (`render::Readback`, which keeps its bitmaps and pixels; `NshView::changes`, `Surface::whole_change`); a transition's `sample_from` drawn offscreen when it starts (`render::draw_offscreen`); what is behind a view read back from the window's target before it draws (a partial frame that meets such a view draws all of its box and overflow); pages and dialogs through a shader as a hosted `NavItem` over the stack or the root, playing recordings of their two sides on the shader's own transition clock, ended at once when their window finds the device lost (those of another window draw no recording of the lost device) |
| GPU views | `gpu_view.rs` | `gpuView` frames rendered by the app's wgpu renderer on the surface's render thread (`nsh_engine::gpu::GpuViews`, one per surface, made with the first GPU view), drawn as Direct2D bitmaps over the background and under the content and children, clipped to the rounded box as a shader's fill; frames go to textures shared with the window's Direct3D 11 device and are opened and fenced as a shader's (`shader::open`, `shader::signal_drawn`), and a texture that cannot be opened sends the view back to frames read back (`shader::upload`), from the next frame of its window. A client of the surface's frame ticker asks for the frames due only while a view wants one, sizing each view at the scale of the window it shows in; a view out of sight (`shader::in_sight_on`) renders nothing until a frame of its window finds it in sight (`gpu_view::reveal`). The render thread wakes the window (`WM_NSH_SHADER_READY`) when it has events or frames, so events emitted after the ticker stopped still reach the views' `NativeEvent` listeners; see [gpu-views.md](gpu-views.md) |
| Scroll views | `scroll.rs`, `nsh_core::scroll` | Offsets of their own (`ScrollState`, with the physics and gestures in `nsh_core::scroll`, shared with GPUI and Linux; `scroll.rs` draws the indicator and spinner and walks the view tree), reported as UIKit's `contentOffset`; wheel / touchpad / touch and pen scrolling with UIKit-like deceleration, snapping, paging, sticky cells, rubber banding for touch drags (wheels stop at the edges; mouse drags never scroll: they are the app's, for pans, responders and text selection; pull to refresh needs a touchscreen); the keyboard (arrows by 40 pt, Page Up / Page Down and Space / Shift+Space by 87.5% of a page, Home / End and Ctrl+Home / Ctrl+End, animated); mirrored horizontal lists for right to left; an indicator that fades and that the mouse drags as a scroll bar, shown and kept as on Linux; it runs along the part of the view the scroll views and clips around it leave in sight (`NshView::visible_bounds`, `ScrollState::thumb_within`), so a horizontal scroll view taller than the vertical one it is in (a `DiffView`'s or `Editor`'s side) keeps its bar at the bottom of the viewport; a built-in bar (`StickyCell::pinned`) is shifted to that same visible part (`nsh_core::scroll::visible_bar_shift`), and a parent that scrolls or a clipping ancestor that resizes walks only branches holding a nested scroll view (`scroll_count`) to pin those bars again; anything else that moves or resizes the views around it pins them again too (`scroll::pin_bars`) |
| Input | `input.rs`, `window.rs`, `nsh_core::input` | Its own hit testing over the views (frames, scroll offsets, 3D transforms inverted, `pointerEvents`, `hitSlop`, `overflow: hidden`, `Overflow` areas); mouse from the `WM_*BUTTON*` messages (synthesized mouse moves and buttons from touch/pen carrying `MI_WP_SIGNATURE` are ignored), touch and pen from `WM_POINTER*` (a pen's `WM_POINTERENTER` / `WM_POINTERUPDATE` / `WM_POINTERDOWN` / `WM_POINTERUP` / `WM_POINTERLEAVE` / `WM_POINTERCAPTURECHANGED` also drive `HOVERED`, `onMouseEnter` / `onMouseLeave` / `onMouseMove` / `onMouseUp`, barrel-button `onContextMenu` / `onAuxClick`, cancel hover/press cleanup, and `PointerType::Pen` pressure/tilt metadata, while finger touches stay touch-only); touches for the responder system with `panActivation` gates; presses, long presses, hover and pressed states (a text field takes its own clicks: only an `Input` listening to presses hears a press on its field, `onPressDown` as it goes down and `onPressUp` and `onPress` on release; no view around it does), `onMouseEnter` / `onMouseLeave` / `onMouseMove` (picked at each mouse move, with or without a button down: `pressedButton` is the first of the message's `MK_*` buttons held; heard again where the mouse rests when a modifier key changes with no button down; over a `windowDrag`, `windowControl` or `windowResize` view, non-client area, picked at its `WM_NCMOUSEMOVE` too; a leave message looks where the pointer is and the views hear a move there or a leave, so crossing between such a view and an ordinary one keeps the hover, and a leave that keeps it untracked is looked at again once the queued input is handled; while the system's move or size loop or a held press on a drag region holds the pointer, leaves wait for its end, which tells the views where the pointer is once: `chrome::Tracking`, "Windows, Win32" in `pitfalls.md`), `onContextMenu` (the right button; a field or selectable text nearer opens its edit menu, but where the selectable view around the text, or a view between them, listens: that hears it, as on macOS and Linux (`nsh_core::input::context_menu_target`), and its app's menu takes `copy` / `selectAll` role items, which act on the selection), cursors and content-driven hover repicking (a batch that changes `cursor` reapplies it immediately under a resting mouse once the batch is complete; layout, visibility, tree or hit-test mutations and settled native geometry transitions/animations — `LayoutAnimation`, transform/`clip-path` transitions, and `AnimatedValue` transforms, with zero mid-animation hit testing for native transitions/`AnimatedValue` or overhead on pure color/opacity transitions — coalesce into a single next-turn hover and cursor repick (`input::content_moved`); scroll steps immediately clear hover for exited scrolled descendants while debouncing discovery of newly entered views by 120 ms; repicks stay scoped to the window owning `last`, verify the cursor still lies over that window or its overlay popup keep non-client cursors and other windows intact, clear hover on deactivation (unless focus moved to an overlay popup of that window), hide, minimize, close or app deactivation, and skip hidden, minimized, click-through, pressed or move/size-loop windows); pan / pinch / rotate animated values (Ctrl + wheel, and precision touchpads' pinch, which Windows sends as Ctrl + wheel, pinch the view under the pointer); wheel and precision touchpad scrolling routed to scroll views, staying on the view it began in, and offered first to a web view under the pointer, then to the native components of the view under it (`NativeComponent::wheel`, before the scroll views and Ctrl + wheel's pinch); keys go to the window's shortcuts, the system (dialogs), the focused field, selectable text, navigation, scroll views, then Tab between text fields (see "Keyboard"); the decisions over plain data (what a pointer may start, a press's events, a finger's consecutive taps, hover changes, hit areas, pinches, wheel latching, auxiliary mouse clicks) are `nsh_core::input`'s, shared with the GPUI, Linux and macOS backends |
| Text inputs | `text_input.rs`, `richedit.rs`, `cxx_guard.rs` | Windows' own text box: a windowless RichEdit (msftedit.dll's `ITextServices2` on our `ITextHost2`, no child window) per field, drawn with `TxDrawD2D` into the view's Direct2D target at the content box; the view draws the decoration. Editing, word moves, undo, selection, spell checking (`IMF_SPELLCHECKING` while `autoCorrect` is on, never on masked fields), password masking and IME through TSF (`SES_USECTF`; `TXTBIT_ADVANCEDINPUT` aborts msftedit) are the system's (RichEdit's client rectangle is the content box in window pixels, followed as the field is drawn, and a size change is an extent change too, since RichEdit wraps its lines again only for that; a multiline field's lines are exactly the core's line pitch apart, the font's natural one when no line height is set, and a single-line field's line is exactly DirectWrite's line height, the one its client rectangle is centered by (RichEdit's own is taller for some fonts, which put the value and caret below the placeholder); a field in a window of the app's own maps its points to the screen and takes the IME context through that window, so the candidates sit at its caret); `EN_CHANGE` / `EN_SELCHANGE` (including during composition via `IMF_IMEALWAYSSENDNOTIFY`) / composition notifications become `onChangeText`, selection and `onCompositionChange` events; the host draws RichEdit's caret itself on the blink timer; RichEdit fills a selection with an opaque color, so a `selectionColor` (`nsh_core::selection::highlight_color`) is blended over the nearest opaque background behind the field, else the window's, and handed to it as `COLOR_HIGHLIGHT` with acetate selection off (`InputState::highlight`, followed as the field is drawn), the text keeping its color; formatting shortcuts and Tab are not forwarded; `maxLength` limits what a composition commits (counted in Unicode scalar values, leaving active compositions whole, as on macOS), so RichEdit's `TxGetMaxLength` stays unlimited and TSF / IMM32 compositions and supplementary-plane characters are never clipped mid-preedit; the key down of a typed character is, where spelling is checked, since RichEdit checks and corrects only characters that follow one (`text_input::key`); paste goes through `onPaste` and `EM_REPLACESEL`; offsets converted between UTF-16 and UTF-8; return does what `submitBehavior` says (see "Keyboard"); a right click opens the edit menu (`chrome::popup_actions`), labelled in the language the app shows (`nsh/i18n`), as the role items with no label of the app's menus are; the core sends `DesktopCommand::SetMenuLabels` when that language changes. On MSVC, every call into `msftedit.dll` (`ITextServices2` and TOM) runs through `cxx_guard`'s C++ `catch (...)` barrier using `"system-unwind"` vtable calls so internal `SafeIntException` and OLE C++ exceptions fail the call instead of aborting the process with `__rust_foreign_exception`, and dropping a focused `Editor` sends `WM_KILLFOCUS` and `OnTxUIDeactivate` before killing timers and calling `OnTxInPlaceDeactivate` |
| Keyboard focus and hardware keys | `input.rs`, `keyboard.rs`, `window.rs` | A focusable custom view (one that takes presses, or `focusable`) takes the keyboard focus with Tab / Shift+Tab among the window's stops, a click, `ref.focus()` or UI Automation; while it has it, `WM_KEYDOWN` / `WM_KEYUP` become `KeyDown` / `KeyUp` events (the current layout's logical key, the scan code's DOM `code`, repeats from the message) that the engine bubbles within the window. Mounted `capture_keys` rules take a key before the menu's shortcuts and the native defaults, removing the `WM_CHAR` it would have typed; the app's keymap, window shortcuts and dialogs keep their precedence, text fields pass only function keys and single-line Tab / Shift+Tab outside IME composition (`nsh_core::keyboard::input_passes_key`), and web views and native component windows own their own keys |
| Navigation | `navigation.rs` | The decisions shared with the other desktops (`nsh_core::navigation`: the screens a stack shows and the user popped, transitions' timing, easing and offsets, what going back acts on); pages are child views, only the top one (and the one below during a transition) drawn; NSH draws no header: a page's `header` (the app's view) is a child of the page that the core places at its top, as wide as the page, with the content below it and kept above it (the system header's items of iOS and Android stay hidden); each page has an opaque backdrop in the window's color under the app's content; leaving pages and dialogs that move (`animation`) go as images recorded into command lists; Escape (unless a text field outside the newest dialog has the focus: Escape leaves the field), Alt+Left, the Browser Back key and the mouse's back button send `onBackPress` to the top page when the app listens and pop natively unless its `popOnBack` is false (a stack inside the newest dialog first, else that dialog gets the close attempt, `"cancel"`, and closes when `closeOnEscape`; without a dialog, the app's back listeners hear it before the stacks, and `Command::Back` goes on when none takes it) |
| Dialogs (`Dialog`) | `navigation.rs` | Children of the root above the app's views, at the size of the surface, sliding up or fading in: transparent layers with no look of their own, showing only the app's popup and backdrop (`presentation` is ignored); Tab stays inside the newest dialog, and the field that had the focus when a dialog opened leaves it and gets it back when the dialog closes, unless it was hidden meanwhile (`keyboard::seen`) |
| Alerts (`AlertDialog`) | `system.rs` | Drawn in the surface as items the root hosts, in Windows 11's content dialog style (a rounded card, the default button in the system's accent color), not `MessageBox` / `TaskDialog`: they stay with an embedded surface and never run a modal loop of their own. Alerts and action sheets size their labels and text field with the app's text scale from the mount batch (`setFontScale`), falling back to the host or system scale. An alert's `input` (`AlertDialogInput`) is a single-line windowless RichEdit (`DialogField`, sharing `text_input`'s DirectWrite vertical centering, IME/TSF, Win32 clipboard and edit context menu), focused on open with `defaultValue` and `selectTextOnFocus`, disabling non-cancel actions while `required` and empty, choosing `nsh_core::dialog_default_button` on Return when enabled, and reporting its text in `value` (none on `CloseDialog`) |
| Video | `native/video.rs` | Media Foundation's media engine in frame-server mode on the thread's Direct3D 11 device (a DXGI device manager); each frame is copied into a texture Direct2D draws, so a video clips, transforms and is covered like any view; a new frame, or any other change of what it shows, draws only its view again (`VideoItem::changed`), in the window it is in; `controls` draws NSH's own control bar (play / pause, scrubber, time, mute) |
| Web views | `native/web.rs`, `compose.rs` | WebView2 composition controllers (`webview2-com`, the loader linked statically: apps ship no `WebView2Loader.dll`) drawing into a visual of the window's composition, between the layers of what NSH draws before and after them, so NSH content covers them; the visual is transformed like the view (affine), clipped to its clipping ancestors (axis-aligned bounds) and its own rounded corners, faded with its and its ancestors' opacity, and out of the tree while the view is not drawn (hidden, minimized, concealed screens; `release_surface` unplaces composed items while the window is hidden or minimized without calling `placed(None)` when a secondary window closes); a deleted view's page stays while a removal animation keeps the view on screen. Input is NSH's: hit testing gives a point over the page to it only when no NSH content covers it there (`Hosted::raw`), and mouse buttons, moves and wheels go through `SendMouseInput`, touch and pen contacts through `SendPointerInput` (synthesized ones as the mouse); the page's cursor comes from `CursorChanged`; a click, Tab / Shift+Tab, or `ref.focus()` gives the page the keyboard focus (`Hosted::focus` → `MoveFocus`, WebView2 then takes keys and the IME itself, `GotFocus` / `LostFocus` sync `keyboard` focus, `focus:` state, and `Focus` / `Blur` events, and NSH's fields and custom views blur); `ref.blur()`, hiding, or a click on NSH content returns focus to the host window (`Hosted::blur`), Tab / Shift+Tab out of the page (`MoveFocusRequested`) hands focus to the next or previous stop via `input::tab_from` on the UI thread, and history shortcuts (Alt+Left / Alt+Right, Browser Back / Forward via `AcceleratorKeyPressed`, and mouse side buttons) navigate the page when it has history or forward Back out to `navigation::go_back` in the web view's window. Rasterized at the window's scale (`RasterizationScale`, monitor changes not followed by WebView2 itself); bounds are the view's window pixels (pop-ups and IME candidates are placed from them). `baseUrl` navigates to the base URL and answers that document's request with the HTML (`WebResourceRequested`); a `file://` `src` confines top-level local file navigations to the loaded file's folder and below (`file_read_scope`: `file://localhost/` is the same local path as `file:///`, ASCII case-insensitive with `\` normalized; none for another host, a file at a drive root or a path with a `.` or `..` segment), and any `file://` navigation outside that folder (or in a web view that loaded no file) is refused (`navigation_allowed`); `scrollable={false}` gives the wheel to the scroll views around and keeps the page's viewport from scrolling (`overflow: hidden` on `html` and `body`, scripts still scroll); `desktop={{ allowsBackForwardNavigationGestures }}` is `IsSwipeNavigationEnabled` (touchscreen swipes); the URL schemes the app serves (`url_scheme`, `native/web_scheme.rs`) are custom scheme registrations of the environment (with an authority, as secure, every origin allowed: without an authority `fetch` never reads the scheme and `https` pages read nothing of it, verified on Windows 11), collected per profile folder from the web views' first props and fixed when the folder's first environment in the process is made, then answered per web view through `WebResourceRequested` with a deferral, the bytes read by WebView2 from the app's `Arc<[u8]>` through a read-only `IStream` without a copy (answers from other threads posted to the UI thread; requests cancelled when a new document loads, `ContentLoading`, and when the web view goes). One environment per thread and profile folder (`%LOCALAPPDATA%\<app id>\WebView2`), the controller made from the first props (InPrivate for `incognito`); a placeholder without the WebView2 Runtime or the `webview` feature |
| Native components | `native.rs` | `AppView::register_component(name, factory)`; a `NativeComponent` draws with Direct2D in the view (`draw`) or brings a child window (`window`) that follows its view after every frame, clipped with a window region, above everything NSH draws; a child window that is an embedded `AppView`'s instead stacks in the host window's composition in view order (its window stays for input and returns `HTTRANSPARENT` under host content drawn over the panel); `ComponentContext::emit` / `set_size` / `redraw` from any thread; keyboard focus (#5404): a `focusable` component's view is a Tab stop, and focusing it (`keyboard::focus_view`) calls `NativeComponent::focus(FocusDirection)` after the window took the keys, so a child window can `SetFocus` its first (Tab) or last (Shift + Tab) control; leaving the view calls `blur` and gives the keys back to the parent window if the child still holds them; `ComponentContext::focus_next` / `focus_previous` post `input::tab_from(view)` to the UI thread, the way WinUI islands hand focus out (`TakeFocusRequested`) |
| Accessibility | `access.rs`, `access/table.rs`, `access/text_spans.rs`, `access/uia.rs` | UI Automation: a server-side provider tree answered on `WM_GETOBJECT` (Active Accessibility's requests for the client area and for an event's element too: the touch keyboard finds the tapped field that way), one provider per exposed view (holding only the surface key and node id); control types from `role` / text / press handlers / labelled images; `testID` as the automation id; Invoke, Toggle, ExpandCollapse, SelectionItem, RangeValue, Value, Scroll, Grid, GridItem, Table and TableItem patterns; `ShowContextMenu` (`IRawElementProviderSimple2`) raises `onContextMenu` with no pointer (`input::show_context_menu`, `input::show_context_menu_span` for inline links); pressable inline links inside unlabelled plain text split into a nameless `Group` with interleaved `Text`, invokable `Hyperlink`, and inline view children in document order, while headings and app-labelled text keep their own name and expose only their links; `accessible={true}` groups its content as on iOS and Android; children in tree order, a scroll view's and a page list's (`ViewProps::screen_order`) as they are on screen (`nsh_core::scroll::reading_order`), as Tab; `accessibilityElementsHidden`, `visibility: hidden` (as in a browser) and screens below the top of a stack hide a subtree; `accessibilityActiveDescendant` redirects UIA focus (`GetFocus`, `HasKeyboardFocus`, `UIA_AutomationFocusChangedEventId`, including options in open popup windows) without moving native/RichEdit keyboard focus (`Environment::reads_active_descendants: true`); property, structure and live-region notification events only while a client listens |
| Environment | `system.rs` | Re-read on `WM_SETTINGCHANGE` (and theme / DWM color changes). Color scheme: `AppsUseLightTheme`, live, whatever the app forces (`nsh.json` `"appearance"`, `setColorScheme`: the core resolves it, `system::dark` for what the backend draws); the title bar (DWM's immersive dark mode) and the root's background follow it. The locale (`Intl`) from `GetUserDefaultLocaleName` (not `LANG` / `LC_*`); the preferred languages (`localeSettings()`'s `languages`) from `GetUserPreferredUILanguages` (the display languages, most preferred first); the regional preferences (`localeSettings()`'s `hourCycle` and the like) from the regional format's `LOCALE_STIMEFORMAT` (its hour letter), `LOCALE_SSHORTDATE` (a date picture, read as an ICU pattern by `DatePattern::from_windows`), `LOCALE_IFIRSTDAYOFWEEK` and `LOCALE_IMEASURE` (`GetLocaleInfoEx` with the user's changes); font scale from `TextScaleFactor` (Settings > Accessibility > Text size); reduce motion from `SPI_GETCLIENTAREAANIMATION`; right to left from the UI language's reading direction; the screen reader from `SPI_GETSCREENREADER`; the pixel ratio the window's DPI over 96; `platform.os` `"windows"`, idiom `desktop`, OS version `RtlGetVersion`'s major.minor (10.0 on Windows 11 too); the accent palette for dialogs; safe area and keyboard height 0. The app's state (`lifecycle()`), followed on `WM_ACTIVATEAPP` and the window's `WM_WINDOWPOSCHANGED`, an embedded surface's from its root window, subclassed (`SetWindowSubclass`, only on the root window's own thread: a surface whose root is another thread's follows its own window's messages; the root is the one the surface had when it was made, kept while it lives) to pass them on to the surface's window (`WM_NSH_ROOT` for the moves; `window.rs` `observe_root`): `background` while the window (an embedded surface's root window) is minimized or hidden, `active` while the app is the active one (`WM_ACTIVATEAPP`'s flag, sent per thread; before the first, the foreground window being the process's), `inactive` otherwise; `background` too while the user cannot see the window: the session locked or without a display (`WM_WTSSESSION_CHANGE`), the display off (`GUID_CONSOLE_DISPLAY_STATE`), the window on another virtual desktop (cloaked by the shell, re-read on the cloaking WinEvents), all from the system's notifications, which each surface's window registers for (`presence.rs`; a test's app ignores the session and the display, as on macOS); and from `WM_QUERYENDSESSION` (signing out, shutting down, the Restart Manager), whose answer waits a bounded time for the engine to run the app's handlers, unless the standalone app asked to hear it (`QuitRequestOptions::system` with a `quitRequest` listener): then it is answered FALSE at once with a block reason (`ShutdownBlockReasonCreate`, an English text of NSH's), the app hears `quitRequest` and keeps its state, and `quit()` or `cancelQuitRequest()` removes the reason (`quit_request.rs`, which also keeps the user's pending request and the 110 s bound; the Restart Manager's `ENDSESSION_CLOSEAPP` and `ENDSESSION_CRITICAL` are never held); `WM_ENDSESSION` ending the session stops the engine as quitting does, so quit listeners run and storage is written before it is answered (`session.rs`; an embedded surface hears its root window's). The time zone (`localeSettings()`'s `timeZone`): the setting's zone (`GetDynamicTimeZoneInformation`'s key name) by its IANA name from the ICU Windows ships (`ucal_getTimeZoneIDForWindowsID`, loaded at run time; `UTC` without it), re-read on `WM_TIMECHANGE`. The wake count (`wakeCount()`): one more on `WM_POWERBROADCAST` with `PBT_APMRESUMEAUTOMATIC`, which top-level windows get (an embedded surface's root window passes it on; the app's other windows do not count it again). The network (`network()`): live from WinRT's `Windows.Networking.Connectivity.NetworkInformation` (`GetInternetConnectionProfile` and `NetworkStatusChanged`, `network.rs`), started asynchronously on a short-lived worker thread with `CoIncrementMTAUsage` so WinRT setup stays off launch; maps connectivity level, WLAN/WWAN and IANA adapter type, metered/roaming cost (`expensive`), and background-data/data-limit restrictions (`constrained`). |
| The app's icon | `window.rs`, `notifications.rs` | The window class's icon is the executable's resource 1 (`nsh package` on Windows embeds it); without one, `AppOptions::icon` (an `.ico`: the runner's `nsh\icon.ico`, the development host's `--icon`, which the CLI makes from `nsh.json` `"icon"` in `.nsh/windows/`) is the window's `WM_SETICON` big and small icons at its DPI, so the title bar, the taskbar and Alt+Tab show the app's; the same file is the toasts' `IconUri` |
| Window chrome (`nsh/desktop`) | `chrome.rs` | The title (`SetWindowTextW`); the hidden title bar: `WM_NCCALCSIZE` gives the client area the window's whole height (the side and bottom resize borders stay non-client; a maximized window's top is moved in by the frame it hangs off the monitor by, another one's by Windows 11's visible top border, which would cover the app's top row; Windows keeps the outer size of a window whose frame changes, so placing the main window, `AppView::place_main_window`, gives it back the content size it had before the attributes hid or showed its title bar), `WM_NCHITTEST` answers the top resize border, the caption buttons (`HTMINBUTTON` / `HTMAXBUTTON` / `HTCLOSE`, so Windows 11 shows snap layouts) and `windowDrag` views (`HTCAPTION`, with the system title bar too: the system moves, maximizes and opens the window menu; a primary press on an app's `windowDrag` view is held with the mouse captured, moved by the pointer's offset from the press when not maximized and handed to `SC_MOVE | HTCAPTION` once it leaves the drag rectangle (`SM_CXDRAG` / `SM_CYDRAG`), or delivered to the app as a click on release, pressed where it went down, if the view it went down on is still there and draggable, so overlays close; losing the capture or replacing the app drops it; a double click keeps the system's action); the caption buttons drawn over the app after the tree (46 points wide, as tall as the app's bar: `titleBar`'s `height`, 32 by default; Windows 11's glyphs and hover colors, dimmed while inactive), their non-client clicks handled here, never by `DefWindowProc` (which would draw Windows 95's); `WM_NCACTIVATE` with `lparam` -1 so the old caption is not painted over the app; full screen is `window::toggle_full_screen` (F11's), which tells the chrome to hide the menu bar and zero the title bar's area; quitting (`Application.quit()`, the `quit` role) posts `WM_CLOSE` as closing does, then ends the message loop; `Application.restart()` quits so in the standalone app (`app::request_restart`, nothing in an embedded view) and, when the UI thread's run has ended, starts the executable again with `NSH_RESTART_AFTER` naming this process, whose `run_app` waits for it to exit (at most 10 seconds) before it opens its window (`nsh_core::restart`; a development host, feature `dev`, only quits: `nsh run` ends with it). Menus are Win32 menus: the application menu is the menu bar (`SetMenu`) of the surface's window and of every normal window of the app's own, each with a menu of its own (a window destroys its menu with it), removed while that window's title bar is hidden or it is in full screen (`&` escaped, the shortcut after a tab); a role acts on the window it was chosen in: the one whose bar sent `WM_COMMAND`, whose context menu showed it, or that had the input for its shortcut, in-app context and edit menus (posted as `WM_NSH_MENU`: their modal loop must not run while a batch is applied) are drawn with Direct2D/DirectWrite (`popup_menu.rs`: rounded corners, compact rows, optional icons, scrollable overflow, honoring text scale and monitor DPI) and fall back automatically to Win32 `TrackPopupMenuEx` (`HMENU`) for tray menus, when High Contrast (`SPI_GETHIGHCONTRAST`) or a screen reader (`SPI_GETSCREENREADER`) is active, or if Direct2D creation or painting fails; native menus and the bar are dark with the app through uxtheme's `SetPreferredAppMode` / `FlushMenuThemes` (ordinals 135 / 136) and, for the bar, `WM_UAHDRAWMENU` / `WM_UAHDRAWMENUITEM` plus the line under it after `WM_NCPAINT`; shortcuts matched on key downs before the app's key handling (`input::key`) but after `nsh`'s bindings, the editing roles excepted (they send the field its own Ctrl+key). A menu item's `icon` (not the bar's titles) is `SetMenuItemInfoW`'s `hbmpItem`: a 32-bit premultiplied ARGB DIB section (bottom-up) of `SM_CXSMICON` at the window's DPI, made from the images' pipeline (`image::load_menu_icon`, off the main thread) and centered on its square (`desktop::menu_icon::canvas`) so labels line up, freed after its menu (`IconBitmaps`). Win32 has no template bitmaps: an SVG is painted in the menu text's color when it is made (`COLOR_MENUTEXT` / `COLOR_GRAYTEXT`, or the dark theme's), a disabled bitmap dimmed, and the menu bar's made again when the appearance or the DPI changes. Windows does not repaint a popup it is tracking, so a context menu waits for its icons, at most `ICON_WAIT` (100 ms), with the message loop running, before it opens; a failed icon warns and leaves the item as it is |
| Windows of the app's own (`<Window>`, `Window.open`) | `app_window.rs`, `shell.rs`, `window_state.rs`, `window_close.rs` | A dialog root the runtime opens a window for becomes the root of a top-level window of its own, drawn by `render::window_frame` and sized by `set_root_size`; its input goes through the surface's input in its root (`Surface::input_root`), and hover leaves, the last mouse position (modifier-key `onMouseMove`, keyboard scrolling), and wheel, touchpad, `onWheel`, and Ctrl + wheel zoom latches stay scoped to the window they started in (input in another window ignores or settles them). Each window, the host included, has a `Shell` (`shell.rs`): its kind's window styles and the attributes applied natively. A `pointerEvents: "box-none"` window lets the pointer through where the input's picking finds none of its views under the cursor (`box_none.rs`, `input::takes_pointer`). The close, Escape and blur policies, state and title bar reports, and the main window's close are covered under "Windows" below |
| Overlays beyond the window (`Popover`, menus, a select's list, tooltips) | `popup.rs`, `render.rs` (`popup_frame`), `window.rs` (`popup_message`) | For every view, top-level or embedded (an embedded view's popups belong to the host's top-level window and follow it through `root_proc`'s `WM_NSH_ROOT` and `WM_NSH_ROOT_PRESS`), each shown window (the surface's top-level window, or a window of the app's own) tells the core the work area of its display in its root view's coordinates at every level (the taskbar is a topmost window too and comes back over the others as it is activated, so no level keeps a window over it, unlike the Dock on macOS) (`set_root_overlay_area`) as it shows, moves, or changes display, scale or work area (a drag or resize by hand once it ends: a press on the frame closed its overlays); the core places that root view's anchored overlays there and marks them `ViewProps::beyond_root`. Each such overlay's view stays a child of its root view (focus, keys, hit testing and UI Automation unchanged; UIA rectangles are on the screen already); the window's pass skips it and its changes are no damage of the window (`NshView::in_popup`, answered at once while the thread shows no popup; where the window drew it before is cleared once). A `WS_POPUP` window (`WS_EX_NOACTIVATE`, `WS_EX_TOOLWINDOW`, `WS_EX_NOREDIRECTIONBITMAP`) owned by the window covers what the overlay draws now (its frame through its transform, out by its shadows and outline: `render::drawn_area`) with 12 points of room, and follows it whenever a frame leaves that room or it shrank to a quarter (layout animations and transitions move it between batches); it draws the overlay whole through a DirectComposition swap chain cleared to transparent when its subtree's change stamp moved or the window is drawn whole (`whole_change`), and shows after its first frame (a failed frame shows nothing; a lost device draws all again). Over the overlay's frame its mouse, touch and pen messages go to its window's input at the same point (`MapWindowPoints`; the app window's input root entered); around it (its shadow, the room for motion) presses reach the window below, of any process, as on a system menu's shadow: the popup is layered and, while one shows, a 16 ms timer sets `WS_EX_TRANSPARENT` on it unless the cursor is over its overlay's frame (as `box_none.rs` does; a held button keeps it as it is, and turning it back reports the pointer, `popup::report_pointer`, since the move that came over the overlay went below), with `WM_NCHITTEST`'s `HTTRANSPARENT` for this thread's windows meanwhile. A leave the popup hears while the cursor is still over it (tracking armed by a reported move) is ignored rather than reported again, which would loop. It keeps its own presses' capture (losing it with a button down cancels the press), passes the wheel and the cursor to its window, and never activates (`MA_NOACTIVATE`), so the window keeps the keyboard and IME. Moving from the window or one popup into another popup of it reports the pointer again after the leave. A press on the window's frame, or another app taking the foreground, is `press_beyond_root_of` that window's root: its overlays hear `onPressOutside`. Popups close as their overlay leaves, stops being beyond the root, or its window hides or goes. Batches without such overlays check each shown window's root once, allocating nothing. UI Automation exposes each open popup as a tree of its own under the popup window, as a system menu's window is beside the window it belongs to (`access/uia.rs` `tree_of`): the popup answers `WM_GETOBJECT` with a fragment root whose children are the overlay (or its elements), its window's tree leaves them out, their `FragmentRoot` and parent are the popup's, point queries over the popup hit them (in the window's root view's coordinates), and their rectangles stay the window's, unclipped by it; their keyboard focus is the window's. A window's dev snapshot (`render::snapshot`, `app.screenshot`) is its client area: overlays over it are drawn in it as the screen shows them there, and what a popup shows past the window is not in it. |
| Login item (`Application.launchAtLogin()`, `setLaunchAtLogin`) | `login_item.rs` | A value of `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` named by the app id (an empty id is `EINVAL`), holding the quoted path of the executable the app started from (`nsh_core::restart::program_path`, taken as the backend is made at the app's start; at most 260 characters, the `Run` key's limit: `ENAMETOOLONG` beyond; a path that is not Unicode, an unpaired UTF-16 surrogate in it, is `EINVAL`, and a value that is not reads as naming no executable); written only when the app asks for a change that differs, since a program the key started should not write to it while it runs. A value naming another executable reads as disabled and stays on disabling (paths compared as Windows compares them: case, separators and a verbatim `\\?\` or `\\?\UNC\` prefix aside). Settings and Task Manager turn an app off in `...\Explorer\StartupApproved\Run` (a binary value of the same name, its first byte odd), read as `requiresApproval` and never written (its format is not documented: a mark missing or of a form not known reads as approved). `AppView::load` gives the engine the backend only in `run_app`'s own view (not one embedded beside it) with `AppOptions::login_item`, which `nsh-windows-app` sets unless `NSH_APP_DIR`; the installer's `[Code]` removes the value on uninstall when its program (read as `names` reads it, the value taken as written or with its environment variables expanded, since Inno Setup does not give its type) is that installation's executable (`nsh-cli` `windows.rs`) |
| Clipboard | `system.rs` | The Win32 clipboard (`CF_UNICODETEXT`, `HTML Format`, `"PNG"` + `CF_DIB`, `CF_HDROP`); reads are synchronous, so `Clipboard.readText` is answered at once. `Clipboard.writeImage` writes `"PNG"` and a bottom-up 32-bit `CF_DIB`: PNG inputs keep their original bytes, while other `image/*` formats decode via WIC (falling back to the `image` crate when a codec such as WebP is missing), apply EXIF orientation, and encode to PNG alongside `CF_DIB` |
| Networking | `nsh_engine::net` | ureq (rustls, the system trust store), one thread per request, streaming both ways; only connecting and the response head have deadlines |
| Dev | `dev.rs` | The dev server client on its own thread; the status pill and the error overlay drawn as items the root hosts, above the app and its dialogs; Ctrl+R and F5 reload the latest build |

Canvas command lists use grayscale text antialiasing, as the rest of the window. When font
smoothing is disabled, they use aliased antialiasing to match DirectWrite's rendering mode. Canvas and blurred
text shadow recordings are rebuilt when the pass's text rendering parameters change; shadows are also rebuilt
when the pixel scale changes.

## Keyboard

`WM_KEYDOWN` / `WM_SYSKEYDOWN` become `KeyEvent`s (`window.rs`) that `input::key` hands, in order, to:

- **The window's shortcuts** (`Surface::shortcuts`, wherever the focus is): the standalone app's F11 (`app.rs`: full
  screen on the window's monitor, `window::toggle_full_screen`; an embedded `AppView` has none) and the dev host's
  Ctrl+R and F5 (`dev.rs`). F11 acts on the window the key went to and no other (`app_window::full_screen_target`); in
  one that cannot go full screen (`full_screen_eligible`: a dialog, panel or popup the app did not make resizable and
  maximizable, a window a modal one disabled) it goes on down this list. Alt+F4 is `DefWindowProc`'s.
- **Dialogs** (`system.rs`): Tab / Shift+Tab between the optional text field and enabled buttons, arrows between enabled buttons, Return (in the text field: commits an IME composition or chooses the last `"default"` action when enabled; on a button: activates it, as Space does), Escape (cancels an active IME composition or closes/cancels the dialog), and standard single-line editing, clipboard and context-menu keys while the text field has focus.
- **The app's shortcuts** (`nsh`'s `keymap`, `keymap.rs`; see "App shortcuts" below), then **the focused custom
  view's raw keys** (`keyboard.rs`; see "Hardware keys on custom views" below): its `KeyDown` is dispatched whatever
  its capture rules say, and a `capture_keys` rule of the view or its enabled ancestors consumes the key before
  everything after this. A consumed key was taken out of `TranslateMessage` before the loop translated it, so it
  made no characters.
- **The application menu's** shortcuts (`chrome::shortcut`, the editing roles excepted; the full screen item's, F11 by
  default, only in a window that can go full screen, as above).
- **The focused field** (`text_input.rs`): arrows (Ctrl: by word; Alt+Left / Right are left for navigation), Home /
  End (Ctrl: the text's edges), Up / Down and Page Up / Down in a multiline field, Backspace / Delete (Ctrl: a word),
  Ctrl+A / C / X / V / Z / Y, Ctrl+Shift+Z, Ctrl+Insert / Shift+Insert / Shift+Delete. Return does what
  `InputConfig::submit()` says (`return_key`): a single line submits; a multiline input whose return submits does so
  on a plain return or Ctrl+Return, and Shift+Return or Alt+Return insert a line break. While the IME composes it
  takes the keys it uses (they come as `VK_PROCESSKEY`), so a return that commits a composition submits nothing; one
  that comes anyway with a composition pending only completes it (`CPS_COMPLETE`), and the commit is reported as the
  IME's are. Escape is reported and goes on.
  Characters come as `WM_CHAR`; control characters (Ctrl+Backspace's 0x7F, Return's `\r`, Tab) are dropped there.
  Typing, editing keys, IME messages, edit-menu `Menu` / `Shift+F10`, keymap editing / composing checks, keyboard
  scroll suppression and caret activation all apply only to a focused field in the window receiving the input
  (`Surface::input_root`, or the IME message's window).
- **Selectable text** (`text.rs`) with a selection: Ctrl+A, Ctrl+C / Ctrl+Insert, Escape.
- **Navigation** (`navigation::key_pressed`): Escape (which leaves a focused field outside the newest dialog instead;
  in a dialog's field it goes back in that dialog), Alt+Left and the Browser Back key (also from a field) go back.
- **Scrolling** (`scroll.rs`), then **Tab / Shift+Tab** (`input::tab`): the next focus stop in tree order — a text
  field or a focusable custom view (`keyboard::is_stop`) — (a scroll view's content as it is on screen,
  `nsh_core::scroll::reading_order`: a list's recycled cells are not in their rows' order) within
  `navigation::focus_scope` (the newest dialog of the window the input is in, else the surface); a field's text is
  selected as in Windows' dialogs, a custom view reports its focus and scrolls into view. A stop has an area: what a
  `display: none` view holds is laid out at no size and passed by (`keyboard::has_area`).

A handled Alt combination swallows its `WM_SYSCHAR` (Alt+Return makes one, which `DefWindowProc` would beep at) and
the Alt release (which would open the window menu). Shortcuts read virtual keys, which follow the key's US letter
under non-Latin layouts (Cyrillic, Greek), so Ctrl+C is the same key on all of them.

`onKeyPress` reports what UIKit's does: the typed text (`"Enter"` for a line break, and for a return that submits),
`"Backspace"` for a deletion (in an empty field too) and `"Escape"`. Pasted text (Ctrl+V, UI Automation's
`SetValue`) and undone edits report nothing.

**App shortcuts** (`nsh`'s `keymap`, `keymap.rs`): `input::key` matches every key down against the mounted table
(`Keymap::find`) right after the window's shortcuts (`Surface::shortcuts`: full screen, the dev host's reload) and
the dialogs (`system::key`), and before the application menu's shortcuts (`chrome::shortcut`), the focused field,
selectable text, navigation and scroll views. A match is consumed and reported as the root's `KeyCommand`; its
queued `WM_CHAR` / `WM_SYSCHAR` (`PeekMessageW`) are removed only when the message was translated at all
(`KeyEvent::translated`): an untranslated key — a captured private `WM_NSH_KEYDOWN`, or input synthesized in the
backend — queued none, and none are taken for it. An auto-repeat (`KeyEvent::repeat`) of a binding without `repeat`
is consumed silently.
Keys are matched by virtual key code (letters and digits on every layout, punctuation by the US `VK_OEM_*` keys); a
focused text field counts as editing (`when`). With feature `dev`, Ctrl+R is never matched (the dev host reloads).
A focused secure text field (`secureTextEntry`, NSH's windowless RichEdit; hosted child `HWND`s receive their
`WM_KEYDOWN` directly and never enter `keymap::key`) keeps the keys that type a character (including Space, keypad
characters, non-US keys, and AltGr keys that queue a character or dead key), Backspace and Delete before shortcut
matching — `when: "always"`, pass-through and typed-character bindings included — so a password's characters never
reach JS (`keymap::types_secret`, nsh#6800); `Ctrl`, `Alt`, `Win` and non-typing `Ctrl+Alt` shortcuts and keys that
type nothing (Return, Escape, Tab, arrows, function keys) keep their bindings.

**Hardware keys on custom views** (`keyboard.rs`): a view that is a focus stop (`focusable`, or one that takes
presses, `ViewProps::focus_stop`) takes the keyboard focus with Tab / Shift+Tab — the same traversal as fields, in
the newest dialog of the window the input is in — a click (the view or its nearest focusable ancestor), `ref.focus()`
/ `blur()`, or UI Automation's `SetFocus`. A click on no stop (blank space) blurs the field of its window: a
field is drawn here, not a system control that loses the focus to the click by itself. While it has it, every
`WM_KEYDOWN` / `WM_KEYUP` becomes a
`nsh_core::KeyEvent` (`KeyDown` / `KeyUp`) dispatched at that view, which the engine bubbles to enabled listening
ancestors within the same window:

- `key` is the current layout's logical key as DOM's `KeyboardEvent.key` names it: DOM spellings for named keys
  (`Enter`, `Escape`, `Tab`, `Backspace`, `Delete`, `ArrowLeft`, `F5`, `Shift`, `Control`, `Alt`, `Meta`, ...), the
  character a printable key types in its actual case, with Shift and Caps Lock (a reported `é` stays `é`, never
  forced onto a US key), and `"Unidentified"` for a dead key or a key the layout cannot name. The source's own
  translation is used as it is: AltGr (Windows reports it as Control+Alt) keeps the character the layout provides
  (`@` for AltGr+Q); only a Control/Alt combination that makes a control character (Ctrl+A's 0x01) falls back to the
  key's own character (`a`). The dedicated Play key reports `MediaPlay`, and the combined key reports
  `MediaPlayPause`. A keypad key with Num Lock off is the navigation key it is (or `Clear`, `Delete` for
  `5` and the decimal point).
- `code` is the DOM `KeyboardEvent.code` of the message's scan code with its extended bit: the key's physical place
  on any layout (`KeyA`, `ArrowLeft`, `NumpadEnter`, `Numpad1`, `ShiftLeft`/`ShiftRight`,
  `ControlLeft`/`ControlRight`, …), never derived from the layout's character or the virtual key; `""` when the
  message carries no scan code, as input injected as text does. `modifiers` are the keys held after the
  transition, `repeat` is the message's previous-key-state bit, and `default_prevented` says whether a capture rule
  took this press. `timestamp` is the message's `GetMessageTime`, placed on `Surface::clock` (the touches' clock)
  by its age against `GetTickCount`, so the 32-bit tick count's wrap after 49.7 days never shows; input the
  backend makes itself (`time: 0`) is timed when reported.
- `capture_keys` is read from the mounted props of the focused view and its enabled ancestors, with the app
  keymap's own keystrokes (`crate::keymap`: virtual keys, so Ctrl+C is the same key under a Cyrillic layout):
  `KeyCapture::All` takes every key, `KeyCapture::keys([...])` the listed shortcuts, and a key without a shortcut
  (a modifier key, an unidentified one) only `All` — except Windows' close shortcut (`Alt+F4`) and IME-processed keys
  (`VK_PROCESSKEY`), which are never captured even under `All` (the view still hears them with
  `default_prevented: false`, while `TranslateMessage` and `DefWindowProcW` run normally; `Ctrl+Q` and `F11` stay
  capturable for terminal and editor views). A captured key is consumed before the application menu's
  shortcuts and every native default (Tab's traversal, Return/Space pressing, a context menu, scrolling); the
  app's keymap, the window's shortcuts (F11, the dev host's Ctrl+R) and the dialogs over the app keep their
  precedence. The event is still dispatched, with `default_prevented` set; the listener runs on the app's frame
  afterwards, so it reports the decision made before `TranslateMessage` rather than vetoing it synchronously.
  `KeyCapture::Text` (`captureKeys="text"`) leaves `WM_KEYDOWN` in `TranslateMessage`: when a typing key (a
  printable character, a dead key, an AltGr character or dead key, or a `VK_PACKET` character — not Space, named
  keys or shortcuts) arrives on a non-input view inside an enabled rule ancestor, it focuses the first visible,
  enabled, editable `Input` in that ancestor's subtree within the same window, reports `KeyDown` with
  `default_prevented` set on the previously focused view, and lets the queued `WM_CHAR` (or pending dead key)
  deliver to that input.
- A captured key is not translated into characters at all: the thread's `WH_GETMESSAGE` hook (and the standalone
  loop, should the hook be unavailable) asks `keyboard::suppress_translation` before `TranslateMessage`, and a
  consumed key down becomes the private `WM_NSH_KEYDOWN` / `WM_NSH_SYSKEYDOWN`, which `TranslateMessage` ignores and
  the window procedure handles as the key down it was. `suppress_translation` leaves keys untouched while a modal
  alert dialog is shown over that window (`system::dialog_shown_in`), for `VK_PROCESSKEY`, and for `Alt+F4`. No
  `WM_CHAR` / `WM_SYSCHAR` is made, and the message queue is
  never inspected, moved or restamped: a character queued before, around or after the key keeps its place and its
  delivery. The hook is thread-scoped, so an embedding host's own message loop is covered without a DLL.
- Keyboard ancestry for interest and capture follows `ViewProps::key_parent` when core sets it (a view a native
  surface portals at a root it does not logically live under, such as an `Overlay`): the walk uses the logical parent
  instead of the mounted `Insert` parent, and still stops at a window of the app's own. The override is read from
  the cached `ViewProps` (core updates it on portal creation/reparent), so no extra mount item is sent. Focus, hit
  testing and layout keep the mounted parent; the notification is still dispatched once to the focused view and the
  engine bubbles it to the logical ancestors.
- A modal presented over a window saves the custom view with the focus, as it saves a text field, and gives it back
  when it closes if that view is still attached, enabled and shown in a window no modal covers. When the window is in the
  background, native `SetFocus`, UIA focus announcement, and hosted child focus are deferred until the window receives
  `WM_SETFOCUS` (or an explicit `focus()`).
- The raw path is for a focused custom view (or the window's root when nothing is focused); a focused text field
  (`Input`, the system's RichEdit and IME) passes only the keys it does not use (`nsh_core::keyboard::input_passes_key`:
  function keys, and Tab / Shift+Tab on a single-line field, outside an IME composition) to its keyboard ancestors'
  listeners and `capture_keys` rules, keeping every other key and all text for itself, and a hosted web view or native
  component owns its own keys. A view that is removed, concealed or disabled loses the focus (a `Blur`) without a
  synthetic key release, and so does a custom view or a text field that a batch hid (`display: none` lays it out at no
  size, or `visibility: hidden` around it), when the batch is applied (`keyboard::release_hidden_focus`, as macOS's); a
  real release the window gets is reported on whichever view has the focus then. `ToUnicodeEx` supplies the logical key
  from the current layout (never a US guess), always with its keyboard-state-not-changed flag (0x4), so a
  dead key read for an event (also an AltGr-layer one) is never stored and the layout's pending composition is left
  alone; a dead key's composition is committed through `WM_CHAR` (and the IME), never as the event's key.

## Checking a change: `nsh test --target windows`

The development host takes the steps of `nsh/test` tests (`docs/dev/tooling.md`, "On a real platform"): `agent.rs`
implements `nsh_testing::agent::Native`, each call on the surface's UI thread (`UiThread::invoke`), with the input `synth.rs`
makes at the input module's entry points, so it works while the window is in the background or covered (and goes
through NSH's hit testing to web views, as real input does):

- a press is the mouse's down and up at the view's middle (after a move there); back is the mouse's back button
  (XBUTTON1), which goes back from wherever the focus is;
- typing goes into the focused field key by key (`text_input::char_input`), or into the page of a focused web view
  (posted to its window as `WM_CHAR`s); Return, Backspace and select all (Ctrl+A) go through `input::key`, and keys
  without modifiers to a focused page;
- a scroll is precision touchpad events of at most 20 points, one per display refresh (`DwmFlush`: a 16 ms sleep,
  rounded up by Win32's ~15.6 ms timers, sent fewer events than the display shows frames);
- a dialog's button is pressed at its laid-out middle (`system::dialog_point`), or outside the card to close it;
- a screenshot is what the window shows, web views and their layers included, at the window's scale: `PrintWindow`
  with `PW_RENDERFULLCONTENT`, which composes the window's swap chain and DirectComposition content as DWM does,
  whatever covers the window (drawn offscreen with Direct2D when the window cannot be captured: no pages then); the
  appearance is the system's, simulated; the size is the client area's;
- the agent's pointer is the test window's only one (as on macOS and Linux): while a test model is set
  (`Surface::testing`), the window's procedure leaves the user's pointer to the system's default handling
  (`window::users_pointer`: the mouse's moves and leaves in the client area and over the frame, its buttons and wheels
  in the client area, touches and pens), so the user's mouse moving over the window or resting on it never changes what
  a test hovers or presses. Windows sends these with no motion too: a `WM_MOUSEMOVE` to the window under the resting
  pointer when a window above it closes, a `WM_MOUSELEAVE` once another opens over it, which with several apps under
  test on one desktop moved or ended a test's hover and came between a press's down and up. A press on the frame still
  moves, sizes and closes the window. Keys still reach the app.

`dev.rs` hands the model to the surface on the server's test session (posted messages keep their order, so it comes
before the first bundle).

**Headless.** `--headless` (`AppOptions::headless`, `headless.rs`) keeps every window the process shows off the screen:
a `WH_CALLWNDPROC` hook on each thread that makes windows cloaks a top-level window (`DWMWA_CLOAK`) as it is created
and before it shows, the system's dialogs, menus and tooltips included. A cloaked window is a shown one to the app and
to DWM: it lays out, presents and is captured as ever, and only the composition on the screen leaves it out. A thread
that shows a system dialog of its own (`picker.rs`, `file_requests.rs`) holds `headless::cover_thread()`
while it does. What is not a window is kept back where it is asked for: the tray icon is added hidden, a notification
goes to the notification center without its banner, the taskbar button does not flash, and a fatal error is logged
rather than shown in a message box. New code that puts something on the screen without a window of the process checks
`headless::is_enabled()`.

`nsh test` starts the host with `--background` unless `--foreground` (`AppOptions::background`): the app's windows
show without activating and nothing brings them to the foreground, so the keyboard stays with the app the user types
in. The window that would have the keyboard is kept in `window.rs` ("Running in the background"): its fields show
their caret, the agent's keys go to it, and `WindowState.focused` and `closeOnBlur` follow it. `lifecycle()` stays
`inactive`.

```sh
target\debug\nsh test examples\gallery --target windows
echo 'await app.screenshot("a.png"); await app.press("label:Navigation"); await app.screenshot("b.png")' | target\debug\nsh test examples\gallery\App.tsx --target windows
```

The host takes `--bundle <path>` to run a build (`nsh build`) without a dev server; without it it connects to the dev
server on this machine (`--dev-server ws://…/ws` names another); `--trace` logs per-commit timings; `--fps` the
performance monitor's readings once a second ("Performance"); `--data-dir <dir>`
keeps the apps' data there (`nsh test` gives each app a fresh one). Timers are Win32's (~15.6 ms granularity).

## Performance: `--fps`

`nsh-windows-host --fps` (`nsh run --target windows --fps`, `nsh test --target windows --fps`; `AppOptions::fps`, `NSH_FPS=1`, the app's `setFpsEnabled`)
logs one `nsh::fps` line a second (`fps.rs`, on `nsh_engine::perf::PerfMonitor`), in the Linux and macOS
backends' shape: frames shown over the compositor's rate (`DwmGetCompositionTimingInfo`), the main thread's time per
shown frame and its phases (`tick`: the ticker's animations and frame callbacks; `drain`: batches applied as they
arrived; `paint`: Direct2D drawing the tree, of which `canvas` is the canvases' recording and replay; `present`:
`Present`, which queues the frame and is not counted as work), the engine's commits, its busy share, and
the process' CPU (`GetProcessTimes`) and working set, then how much of the window the frames drew: `drawn`, the mean
share of its pixels per frame, and `whole`, how many frames drew all of it (a change whose area is not known, a
composition, a backdrop). While it measures, the ticker runs on every refresh: its ticks
close the frames. While nothing composes, only the frames deadlines run (`Surface::keep_deadline`) are measured. `examples/gallery/tools/perf.py` runs the gallery under it (`--target windows` is the default on
Windows).

### Partial frames

A frame draws only what changed since the back buffer was last drawn, and presents only what changed since the last
frame: changed views queue their old and new painted areas on their surface (`Surface::take_damage`, `NshView::changed`
/ `moved`, the mounter's `redrawn`), `render::frame` draws the tree once clipped to the merged damage of this frame
and the one before (`SwapChain::to_draw`), widened to the whole box and overflow of each shader view reading what is
behind it that the damage meets (`with_backdrops`: the back buffer holds its own earlier output), and `Present1`
presents only the changed rectangles.
Merging (`render::merged`) joins the rectangles that overlap or touch in sweeps sorted by their left edge
(`coalesced`: a sort and a sweep per pass, not a check of every pair); while more than 64 stay apart, their edges
move out to a grid that doubles from 16 pixels, then the pair whose box adds the fewest pixels is joined until at
most 24 are left, so many scattered changes draw near where they are rather than the box around them all.
A frame of several areas draws through a layer masked by their rectangles, and the layer is blended over the back
buffer, so the clear inside it would keep what a transparent window (whose background is clear) had there: such a
window first clears each area on the back buffer under an axis-aligned clip.
A subtree a frame leaves out (hidden, concealed, turned away, out of sight) forgets where it was painted
(`NshView::forget_painted`): its old area was drawn by the change that left it out, and a record kept would add it to
every later change of a view around it (a moved or shrunk panel's rows repainting their old area on each scroll
frame). Each view knows whether its subtree holds a record at all, so these walks stop at subtrees that hold none.
A view taken out of the tree keeps the area its whole subtree was painted in (`NshView::unparent`): a subtree leaves
from its top and is then torn down, and its views, out of the window, cannot queue their own areas any more.
`Surface::invalidate` (theme, size, scale, device loss, composition) and changes it cannot bound draw the whole
window. Changes wholly outside the window (an animation scrolled out of it) draw and present nothing.

`render.rs`'s `a_partial_frame_draws_what_a_whole_one_does` draws a tree whole, changes it (a move, a color, a
removal) and checks that drawing the damage over the old pixels gives the bytes a whole frame gives;
`a_partial_frame_of_a_transparent_window_replaces_its_areas` does so for two areas apart in a transparent window, and
`a_subtree_torn_down_from_its_top_is_drawn_again_where_it_was` for a view with a shadow that leaves after its host.

A view whose own painted area (its box, shadows, outline and shader overflow) meets no damage paints none of its
own decoration in a partial frame: no backdrop filter, shadows, background, shader, content, hosted items, scroll
indicator or border (`render::own_paint_needed`). It is still walked, because its children may reach the damage, and
its clip, opacity group and `set_painted` bookkeeping stay. Views whose own paint has effects beyond its pixels keep
the whole path: hosted items (drawn above the children at their own rectangles), filters and blend modes (drawn
offscreen as one image), and shader views (an effect shader's children are its content, and a shader reading a
backdrop must still call `shader::take_backdrop`, whose pixels are read as its own paint begins; the shader state
that tells the inputs apart is private to `shader.rs`, so every shader view stays conservative). The fixtures
(`a_partial_frame_draws_a_child_without_repainting_its_parent`, `..._keeps_clips_opacity_and_transforms`,
`..._applies_backdrop_readers_with_off_damage_parent` and their siblings) compare every partial frame with a fresh
whole frame byte for byte. A test-only probe counts the decoration entry points by view: the parent whose own area
misses the damage reaches `draw_backdrop`, `draw_background` and the outer-shadow bake zero times (1, 1, 1 before the
skip), while the parent whose shadow meets the damage reaches all three.

A rounded box's `ID2D1Geometry` is made lazily (`decor::BoxShape`). Equal circular corners use
`FillRoundedRectangle`. Unequal or continuous corners share the geometry cache with content clips.
Solid border and outline rings share that bounded cache. Their keys include edge widths or outline
width and offset, so movement and color changes reuse the path. Multi-fill backgrounds take one
clip and draw square fills inside it. Continuous outlines use
`nsh_core::shape::rounded_rect` for fills, clips, borders and shadows. The geometry and shadow keys
include the curve, and shadow slices keep the full corner transition outside the stretched center.
Separately hosted native windows and DirectComposition rectangle clips retain circular corners.

Small solid continuous fills and single-color border rings reuse rasterized coverage after a second request.
The key includes the color, scale, local bounds, radii, border widths and fractional device-pixel
translation on each axis. The bake snaps outwards in target pixels. Movement by whole pixels can
then reuse it without shifting the antialiased edge. Fades applied to the brush, larger shapes and
transforms other than translation use the vector path. The size limit is 512 physical pixels per side.

Large translated continuous-corner panels with simple shape children can record the children once and replay them
through disjoint pixel-aligned bands (`render::corner_clip`). The center uses a rectangle. The top,
bottom and any fractional side pixels keep the geometric mask. Dense command lists, transforms,
text and native content keep the whole clip. On opaque targets with no open translucent layer,
`DrawCx::clip_rounded` applies the partial-damage fast path uniformly to both circular and continuous rounded clips
of any size: whenever every damage rectangle stays clear of the four curved corners and any fractional straight edge,
an axis-aligned clip matches the rounded geometry layer byte-for-byte without pushing a Direct2D layer.

Drag-selection updates stay local to the changed lines and avoid repeated subtree walks (`selectable_view.rs`,
`text.rs`, `mount.rs`). `Texts::of` collects text frames in one top-down `O(N)` pass accumulating `to_area: Mat4`
(skipping `hidden`/`concealed` subtrees) and caches `Texts` across `PointerKind::Down` / `Move` / `Up` until
invalidated by a geometry- or content-changing mount batch (`item_keeps_selection_geometry` keeps the cache on
visual-only `ViewStyle` and non-selectable `ViewProps` updates), native scroll (`scroll::Host::{moved, relayout}`,
`pin_sticky`), or animated/transitioned transforms and frames (`animation.rs`, `transition.rs`). Selection changes
(`text::set_area_range` and standalone `text::select`) compute the symmetric difference of UTF-16 ranges and call
`NshView::changed_rect` for only the changed highlight bands; `WinLayout::range_rects_clipped`,
`background_rects_clipped`, and `Painter::paint_clipped` skip lines outside the range's `stop_range` or the current
visible/damage vertical clip (`ink_y` plus conservative glyph/decoration overhang), and `DrawnText` caches
`paint_overflow` and `decoration_reach`.

Decoration bitmaps (fills, rings, blurred shadows and conic gradients) live in a 96 MiB LRU cache whose eviction knows the
drawing pass: `render::draw_into` opens a frame (`decor::begin_frame`, nested offscreen passes share it, `Drop`
closes it on early returns), `get_or_make` records it beside the LRU use, and eviction drops other passes' bitmaps
first, so a pass keeps what it draws with. When every cached bitmap is current the bound still wins and the oldest
current bitmaps go; the bitmap just returned is already cloned out for its caller.
The stop collections of linear and radial gradients (`decor/gradient.rs`), a texture each, are kept while recent passes
use them, at most 256.

Outer shadows and translated continuous inset shadows use a compact bitmap where the middle can
be stretched. The outer slices retain the blur and full corner transitions of both the mask and the
spread shape. Width changes preserve the fractional pixel extent, and the joins land on target pixel
boundaries. Small boxes keep a whole bitmap. Blur rounding can change the faint tail by a few levels.

To compare continuous and circular corners, run the same 100 moving cards as the Linux benchmark.
The first command opens a window. Keep it visible and run the test alone. The other two run offscreen.

```sh
cargo test --release -p nsh-platform-windows --lib continuous_corner_frame_cost -- --ignored --nocapture --test-threads=1
cargo test --release -p nsh-platform-windows --lib continuous_corner_throughput -- --ignored --nocapture --test-threads=1
cargo test --release -p nsh-platform-windows --lib continuous_corner_extended -- --ignored --nocapture --test-threads=1
```

Each scene warms up for 30 frames and samples 180. Window intervals measure ticker cadence, including
display pacing. The offscreen result is the median time per frame across batches of ten full redraws
at 1200 × 800 points, including one readback per batch. The extended cases cover half-point scrolling,
large clipped panels and resizing shadows at the reported scales. Compare builds at the same settings.

What a frame costs then follows what changed: the gallery's Stocks page (~690 views, 1200 × 800 points on a 150%
display) changes ~34 views a frame (pulsing sparklines, prices, the chart's live point), drawn in ~1.4 ms of
`paint`. Canvases record their animated tail only (see the table above), omit paints whose current values cannot
change a pixel, and ask for the cached damage of the slots that changed when the drawing lets them bound it (the full
`DamageScan` scans otherwise); views without content of their own push no clip, and views out of sight are not drawn,
under any clipping ancestor.

### Static Canvas backgrounds

Partial frames that intersect the same dense vector drawing repeatedly can reuse a device bitmap
(`canvas/raster.rs`). After three partial draws at the same pixel size and DPI, a list of at least
1,024 operations qualifies if it starts with a solid or linear-gradient fill covering the canvas
opaquely and has no animated slots, text, images, clears or composite operations. Only integer
pixel translations at the original scale use the bitmap. Full frames, snapshots, other transforms
and allocation failures use the command list.

A new recording (including a device change) discards the bitmap. The BGRA8 pixel budget is 16 MiB
per canvas and 32 MiB per UI thread. A canvas exceeding either limit keeps replaying its vectors.

### Motion-scoped subtree cache

While a qualifying subtree undergoes a pure 2D translation — a style `transform` transition touching only `TranslateX` /
`TranslateY` with non-transform style fields equal, a same-size layout frame move, a vertical-shift (`Bounce`)
keyframe (`nsh_core::transition::Live::pure_translation`, doc-hidden internal plumbing), or an imperative `Animator`
pure-2D translation (`anim_translating > 0`) under a pure-translation `world` matrix — `render/motion_cache.rs`
(`try_draw_cached`) rasterizes its interior once into a transient `ID2D1Bitmap1` and blits it with a single
whole-pixel `DrawBitmap` call on subsequent frames of that motion. A view enters the cache only when drawn directly to
a window (`cx.window.is_some()`, `!cx.offscreen`, `!cx.capturing_motion_cache`), with no enclosing layer, flatten, or
clip path (`!flatten_self && !layered && !has_clip_path`), a complexity floor checked on capture miss
(`MIN_DESCENDANTS = 16` visible descendants, or `MIN_CANVAS_DESCENDANTS = 4` when a `<Canvas>` is present), and
physical dimensions in `64..=8192` px (`MIN_SIDE_PX..=MAX_SIDE_PX`) within `MAX_SINGLE_LAYER_BYTES` (48 MiB).
`scan_subtree` excludes subtrees holding unclipped native items (`state.has_unclipped_natives()`, such as child
`HWND`s), DirectComposition visuals (`item.composed()`), an input with an active IME composition
(`text_input::is_composing`), `windows_backdrop`, non-`Normal` `blend_mode`, visible `backdrop_filters`,
backdrop-reading shaders (`Surface.backdrop_readers`), or non-affine descendant transforms; on an opaque target
outside translucent layers, caching is also declined when no uniform opaque ground can be resolved and the subtree
contains text or inputs, so DirectWrite never degrades ClearType to grayscale in a premultiplied bitmap.

Each `Node` (`view.rs`) splits its monotonic stamp into `changes` and `content_changes`, paired with `cached_painted`
(the view's last blitted window rectangle while cached). Pure 2D translation ticks call
`NshView::moved_translation_only`, which stamps `changes` on `self` and strict ancestors but `content_changes` only on
strict ancestors, letting `self` validate a cache hit in O(1) against `(surface_key, id)`, `view.ptr_id()`,
`content_changes`, `cx.whole_change`, scale, theme, `gfx::generation()`, and (for Tier-3 ancestor/window grounds)
re-validated ground and earlier-sibling overlap along the swept motion bounds. Every dynamic change inside the
subtree — descendant restyle or layout, `unparent` and cross-root `insert_before`, focused windowless input caret
blinks (`text_input::blink::tick` → `toggle_caret_phase` → `view.changed()`), IME composition start/edit, child
transitions or keyframes such as `Spin` (`transition::tick` / `animation::write`), async `<Image>` / placeholder /
`<Canvas>` decode, fade, or GIF/WebP frame (`image::loaded`, `fade_tick`, `step`, `canvas` `load_bitmap`), and inner
`<Scroll>` offsets, indicators, or sticky cells (`scroll::Host::{moved, relayout, redraw}`, `pin_sticky`) — stamps
`content_changes` up to the root and unions any ancestor's `cached_painted` into the damage rect so partial frames
never leave stale pixels even if the sliding parent stays stationary. Two mid-motion content misses
(`THRASH_LIMIT = 2`) free the bitmap immediately and mark the entry bypassed for the rest of that motion so a
continuously animating child does not thrash offscreen captures.

To preserve ClearType and 1 px hairlines across 100–200% fractional DPI, `resolve_opaque_ground` picks a uniform
opaque background via three tiers — `SelfView` opaque `background_color`, a full-bleed solid opaque direct `Child`, or
the nearest uniform opaque `Ancestor` / `Window` clear color with no overlapping earlier siblings along the swept
motion bounds (capped at `MAX_SIBLING_SCAN_NODES = 64` nodes per check) — so the bitmap uses `D2D1_ALPHA_MODE_IGNORE`.
`phase_locked_geometry` anchors capture coordinates to the resting target's physical pixel grid
(`world_translation + target_delta`), and hits blit under an identity transform with `DrawBitmap` and
`D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR` (never `DrawImage`, which inserts `CLSID_D2D1DpiCompensation` at non-96
DPI), keeping outer shadows before the blit, rounded/edge-AA clips around it, and borders after it. Blits outside
`cx.damage` are culled while still replaying translated hosted item rects into `cx.drawn`, updating `painted` /
`cached_painted`, and calling `text_input::follow_focused_in` so a focused RichEdit field's client origin and IME
candidate placement track the live translated position.

Cached bitmaps live in a thread-local table (`MOTION_CACHES`) bounded to `MAX_MOTION_CACHE_BYTES` (64 MiB) with LRU
eviction (`make_room`); an entry that cannot fit falls back to direct drawing. Idle VRAM stays at zero: entries are
freed on transition or `Animator` settle (`transition::tick` / `frame_changed` / `style_changed` / `deleted`,
`animation::write`, `Surface::write_animations`), detach or ancestor unparent (`clear_subtree_motion_caches`),
off-screen or hidden cull in `render.rs`, window hide/minimize (`Surface::release_surface`,
`app_window::release_surface`), `Surface::drop`, `gfx::trim`, and device loss (`gfx::clear_device_caches`).

Always-on DirectComposition visuals per view were not used: they hold persistent backing surfaces while idle,
complicate rounded clips, outer shadows, and sibling z-ordering, and still require explicit ClearType surface
handling. Premultiplied-alpha bitmaps with grayscale text fallback were rejected because DirectWrite visibly shifts
ClearType stem weight at slide start and settle, and `DrawImage` / linear filtering was rejected for DPI-compensation
blur on hairlines. The `render.rs` fixtures (`translating_subtree_caches_and_skips_descendant_draws`,
`translating_translucent_text_subtree_does_not_degrade_cleartype`,
`translating_subtree_preserves_cleartype_at_fractional_hidpi_and_ancestor_bg`,
`mid_slide_child_restyle_and_unparent_never_leave_stale_pixels`, `mid_slide_focused_input_caret_blink_invalidates_motion_cache`,
`mid_slide_child_spinner_keyframes_invalidates_and_trips_thrash_guard`,
`mid_slide_async_image_decode_invalidates_motion_cache`, `mid_slide_inner_scroll_invalidates_motion_cache`,
`continuous_child_animation_trips_thrash_guard_and_frees_vram`, and
`motion_cache_frees_vram_on_settle_minimize_detach_and_trim`) compare partial cached frames against whole and uncached
direct frames pixel for pixel; `examples/bench/push-sidebar` benchmarks dual push sidebars sliding a 2,016-cell
(8,064-text-run) grid under `--fps --release`.

### Frame pacing

Every swap chain (a window's, a transparent window's composed one, a `Window.open` window's) has a frame latency
waitable object and one frame in flight (two buffers), and a window draws only when its chain holds the free token
(`SwapChain::ready`, a non-blocking poll). Otherwise `render::frame` returns before drawing, the damage and the
invalid flag stay, and a thread pool wait on the object posts `WM_NSH_PAINT` to the window when a frame is free
(posted, not `InvalidateRect`: a posted message comes before the `WM_PAINT`s that wait for the thread's other
messages). A resized window takes the token (`SwapChain::wait_ready`) before it draws in `WM_SIZE` or prepares a
growth frame in `WM_SIZING`. It waits up to 50 ms for the frame in flight, keeping the queue to one frame during
a drag. This is the one place a window's present holds its thread up, for a vblank at most:
an embedding app that resizes an `NshView`, or an app resizing a window again and again, has its UI thread paced
to that window's display meanwhile. A window DWM does not show (hidden, minimized, cloaked) only polls, and a resized
window without the token waits for `WM_NSH_PAINT` as any other.

The gate is what lets several windows share a UI thread (`Window.open`, several `AppView`s in an embedding app): a
blocking `Present(1)` waited for the vertical blank of the other windows' frames, about 60 presents a second for the
whole thread, and the window whose `WM_PAINT` came last kept them: with 2 to 8 windows one showed 60 fps and the others
stopped at their first frames. Each window now shows 60 fps, with 1 to 8 windows on the thread. With the waitable flag
`Present` never waits, so the gate is also what bounds the queue: an ungated chain queues frames up to the device's
limit and shows each about 350 ms late. The device allows 16 queued frames (`MAX_DEVICE_LATENCY`) so its own limit
(three, for all chains together) never gates a window. The frame is shown about 15 ms sooner than with a blocking
present (PresentMon's present to display, p50: 47 → 32 ms at 60 Hz, one window or several). Two frames in flight were
measured and are not used: they bring back that latency (48 ms) for the same frame rate.

## Not implemented, or different

- **Web views** are composed (above), with these limits: a web view inside a view drawn with a projective transform
  (perspective) is not shown (a visual takes no perspective), nor is one whose view a shader draws a picture of (in an
  effect or a running transition, under a screen effect: WebView2 draws the page into its own visual, never into the
  picture), and one inside a filtered view is placed but not filtered; ancestors' rounded clips clip it to their
  bounds (only its own corners are rounded); a `backdropFilter` or `mixBlendMode` drawn over a page does not see it
  (the layer above starts transparent); the image a leaving page or dialog slides out as has no page (its web view
  closed with its views). The layers are presented unsynchronized with the window's swap chain, so for a frame NSH
  content above and below a page may come from consecutive frames while both animate. `baseUrl` answers only the
  document's request: other requests (images, scripts, links) go to the network, and `http(s)` base URLs are the ones
  WebView2 lets the app answer. The URL schemes the app serves are registered once per browser process (WebView2
  requires every environment of a profile folder to have the same registrations): a scheme first asked for after the
  app's first web view was made is not registered (with a warning): pages still load its URLs as images, but `fetch`
  and XHR never reach the handler; a failed request answers 404 rather than a network error; a
  page with an opaque origin (HTML without a base URL) can load them as images but not with `fetch`
  or XHR (WebView2 refuses such cross-origin requests); and since the schemes are registered with an authority,
  `scheme:name/rest` reaches the handler as `scheme://name/rest` (the first segment a host in lower case), so the
  portable form is `scheme://host/path`. A new window (`target="_blank"`, `window.open`) opens nothing, as on the other
  platforms (`NewWindowRequested` is handled: WebView2's own pop-up would be a browser window outside the `webview`
  capability); one for a URL that is not granted reports `onError` like a navigation. Touch and pen input reaches pages as pointer input when it comes from the system
  (swipe navigation needs it). An offscreen drawing of the window has no pages (`PrintWindow`'s capture does). Without
  the WebView2 Runtime (it comes with Windows 11; Windows 10 gets it with Edge) or the `webview` feature, a web view shows a neutral
  placeholder.
- **Native components with a window of their own** (`NativeComponent::window`) stay child windows: they cover NSH
  content drawn over them, except while the window shows a `windows={{ backdrop }}` view, when NSH's content covers
  them (Architecture), and are not in offscreen drawings of the window. Hosting an arbitrary `HWND` in a composition is not
  possible (only content made for it, such as a swap chain or a WebView2 composition controller, can be a visual).
- **Video**: which formats play depends on the installed Media Foundation codecs; there is no poster; the control bar
  always shows while `controls` is on. Unlike GTK, `rate` works.
- **Scroll views**: a zoomable one draws, hit tests and exposes its children through its zoom
  (`ViewState::child_place`); two fingers, a precision touchpad's pinch or Ctrl + wheel over it zoom it around the
  pointer, nearer than a view with pinch values. A notched mouse wheel's step glides (`nsh_core::scroll::wheel_step`,
  150 ms; a notch during the glide adds to its goal) unless the system's animations are off (`reduceMotion`); views that
  snap or page take notches unanimated and settle on a snap point. A precision touchpad's scroll ends once the
  system's glide is spent, so a snapping view then settles on its nearest snap point (`wheel_settle`), as browsers'
  scroll snapping does, rather than moving on in the scroll's direction.
- **`mixBlendMode` and `backdropFilter`** are drawn (unlike Linux), except inside a view that is itself drawn
  offscreen (a filtered or 3D-transformed ancestor): there the blend is normal and the backdrop unfiltered.
  Android's `elevation` is not drawn.
- **Text**: head and middle ellipses apply to a single line only (more lines fall back to a tail ellipsis); color emoji come from COLR fonts only (Segoe UI Emoji is
  one); small caps are not synthesized (only fonts with the `smcp` feature have them).
- **Text inputs**: Tab moves between the focus stops of the window (text fields and focusable custom views);
  keyboard types and autofill do not apply; the IME's composition is drawn inline at the caret. Clicking outside a
  field ends its editing (as on macOS and Linux; a click on another field or on a focusable view moves the focus
  there).
- **Hardware keys on custom views**: a focused custom view hears key downs, repeats and ups with the layout's
  logical key and the scan code's DOM `code`; a dead key's composition is not in the event (the
  committed text goes to the field/IME), and a key the system sends to a hosted web view or a native component's
  window never reaches these events.
- **Accessibility** (UI Automation): an input's Text pattern uses RichEdit's
  displayed rows for point queries, visible ranges and bounding rectangles.
  `ScrollIntoView` scrolls ranges into view (top- or bottom-aligned) without
  changing focus or selection.
  Logical line navigation still follows paragraph breaks. Rectangles respect
  the input and its clipping ancestors, without testing other windows for
  occlusion. A secure field exposes no text. An editor's keyboard sink exposes
  the editor document and selection, without geometry for the document.
  Alerts drawn by NSH (`AlertDialog` / action sheets in `system.rs`) are exposed
  as modal `alert dialog` / `dialog` pane elements (`UIA_IsDialogPropertyId`)
  with their title, message, optional `Edit` text field (exposing `Value` and
  `Text` patterns and `IsRequiredForForm`), and invokable action buttons (with
  disabled state while a required text field is empty), hiding occluded views
  of their window while shown and moving UIA focus with keyboard navigation.
  Pressable inline text links are exposed as invokable `Hyperlink` elements
  (plain body text becomes a nameless `Group` interleaving `Text`, `Hyperlink`,
  and inline view children in document order; headings and app-labelled text
  keep their own name and expose only their links; pressable text views stay
  one element).
  When a focused control names a valid `accessibilityActiveDescendant` in the
  same window (including an option inside an open popup window) outside any
  covering modal or system dialog, UIA reports that item from `GetFocus`, sets
  `HasKeyboardFocus` and `IsKeyboardFocusable` on it while active, and raises
  `UIA_AutomationFocusChangedEventId` when the resolved item changes or clears,
  without moving native or RichEdit keyboard focus
  (`Environment::reads_active_descendants: true`).
  `GetFocus` names what got the focus last. A client's `SetFocus` on a link or
  an element the keyboard cannot reach holds until the keyboard focus moves or
  is asked for again, or a key other than a modifier reaches the control that
  has it, and then comes back to that control (`access::key_pressed`).
  An element the app focuses inside the control that has the keyboard (`Tree`'s
  current row) is announced, while `GetFocus` keeps naming the control.
  `SetFocus`, like every action of a client, refuses disabled elements and those
  a modal covers (`Target::accepts_actions`).
  `Table` and `Grid` views expose `Table` and `DataGrid` control types with
  the Grid and Table patterns; `Row`, `Cell`, and `ColumnHeader` expose
  `DataItem` (rows localized as `"row"`) and `HeaderItem`, with GridItem and
  TableItem patterns derived from mounted roles using unit spans, independent
  nested tables and popup boundaries, and column-header links (unlabelled column
  headers gather their child text as their name while keeping child text
  reachable). `RowCount` and `ColumnCount` count only mounted rows and columns
  (for example, 25 for a 500-row `Table` in a `Scroll`, or the mounted window
  of a virtualized `DataTable`). Horizontally disjoint `Row` parts sharing a
  visual band (such as `DataTable`'s fixed and scrolling regions) are joined
  into one logical row and rows and cells are ordered by their screen position,
  falling back to reading/tree order when unlaid out.
  Live regions raise UIA notifications.
- **No desktop equivalent**: the status bar, input accessory views, `keyboardShouldPersistTaps` (there is no software
  keyboard); the safe area and the keyboard height are 0.
- **Window chrome**: the menu bar is not shown while the title bar is hidden (its shortcuts work; apps open its menus
  with `Menu.popup`), nor on dialogs, panels, popups and overlays; an embedded surface (a child window) only shows context menus, its host owns the window. The
  dark menu bar relies on uxtheme's undocumented messages and ordinals (as Windows' own apps and Notepad++ do).
- **Precision touchpads**: Windows sends its own inertia as more wheel deltas, so a glide cannot be stopped by
  touching the pad.
- **Packaged apps** are a directory with `<name>.exe` and a `.zip` (`embedding.md`); nothing is installed.

### Programmatic window frame and level

A window's bounds are what shows of it (`window_state::visible_rect`): its
window rectangle without the resize borders Windows 10 and 11 keep invisible
outside its left, right and bottom edges, and for a maximized window without
what hangs over the monitor's work area. The compositor's frame bounds
(`DWMWA_EXTENDED_FRAME_BOUNDS`) give them for a window in the normal mode; as a
window maximizes they still are its normal frame's, so a maximized window's are
its rectangle within the work area. A normal rectangle (`rcNormalPosition`, the
placement's bounds) takes the margins measured the last time the window was in
the normal mode (`window::normal_margins`), else the system frame's.
For a frameless window, NSH fits the maximized outer rectangle to the target
work area and the invisible resize border in `WM_WINDOWPOSCHANGING`, after
Windows has resolved the target monitor. `WM_NCCALCSIZE` removes that border
from the client area.
`WindowRef.setBounds`, `center`, `setPlacement` and an opening `defaultPosition`
place that visible frame: the window's rectangle is it grown by the margins.
`WindowRef.setBounds` merges supplied fields with those bounds and uses
`SetWindowPos` without changing activation or z-order. Dimensions include the
non-client area that shows; points are scaled by the surface's current DPI.
Changes are immediate. The `level` attribute uses `HWND_TOPMOST`, `HWND_NOTOPMOST` or `HWND_BOTTOM`;
the last moves to the bottom of the current z-order, and later activation can
raise the window. The top-level guard keeps these commands out of embedded child
windows. The `taskbar` attribute (and `AppOptions::skip_taskbar`) calls
`ITaskbarList::DeleteTab` / `AddTab`; the taskbar adds a tab again whenever a
window is shown, so the choice is kept in the window's `Shell` and applied again
whenever the window is shown.
The `capture` attribute calls `SetWindowDisplayAffinity` with
`WDA_EXCLUDEFROMCAPTURE` (`false`) or `WDA_NONE`; a window opening with the
default makes no call. Before Windows 10 2004 the call fails, which is logged at
debug level, and the window stays in captures. The popups of the window's
overlays (`popup.rs`) take its affinity as they open and as it changes.

### Windows

Every window, the main one and the app's own, is a top-level Win32 window with
a `Shell` (`shell.rs`) that holds its attributes and turns them into window
styles, DWM attributes and taskbar calls; `window_state.rs` reads and sets
modes, bounds and placements in points across the monitors' scales and reports
`WindowEvent::State` once a move or resize settles. The window procedure answers
the close, Escape and blur policies on the spot from the attributes already
mounted: a close the user asks for reports `ClosePress` first and, with
`closeOnPress`, closes the window once the engine has run the app's handlers.
`windowDrag`, `windowControl` and `windowResize` views take part in
`WM_NCHITTEST`, so the system moves, snaps and resizes the window; while no
view of the surface is marked so (`input::props_changed` keeps the set), it
answers each mouse move without a hit test of the views. A window of
the app's own opens hidden and shows after its first frame is drawn. Each window
carries its own content: a UI Automation tree of its own views on
`WM_GETOBJECT`, its popups and dialogs inside its root, its web views in its own
composition and the windows of native components as its children. The app's
keymap, menu shortcuts and the mouse's back button work in whichever window has
the input. Windows has no per-window control offset or workspaces; those
attributes are accepted and have no effect there.

### Transparent windows

`AppOptions::transparent` makes a borderless top-level window (`WS_POPUP`, no
system frame or shadow) with `WS_EX_NOREDIRECTIONBITMAP`, so nothing but
DirectComposition shows. The surface makes its `Composition` with the window and
keeps it (`Surface::base`); the window's own swap chain is then a composition
swap chain with premultiplied alpha (`DXGI_ALPHA_MODE_PREMULTIPLIED`), the
bottom visual of the tree, below web views and their layers, and frames clear
to transparent instead of the window background. Web views reuse that
composition, and only such a window shows `windows={{ backdrop }}` (Architecture). Example: `cargo run -p nsh-platform-windows --example transparent`.

`run_app` also makes the main window composed (with its frame) wherever the system
draws backdrops (Windows 11 22H2, build 22621, and later), and in a development host:
a `<Window id="main" backdrop>` arrives after the window is made, and only a window
being made can drop its redirection bitmap. Until a backdrop comes it draws its opaque
background (`Surface::transparent`).

On those same Windows builds, `app_window::open` also uses DirectComposition for
normal `<Window>` roots. These are the windows users see when the host stays
hidden. NVIDIA Overlay can mistake an animated window using an opaque HWND swap
chain for a game. A premultiplied composition swap chain avoids that detection
on affected systems. Without a backdrop or transparency, `app_window::background`
still clears to the opaque theme color and the system backdrop stays off.

## Local file drops

Views listening to `onFileDrop` register an OLE `IDropTarget` for their surface
window. The embedding UI thread must initialize OLE, as for other embedded COM
features (`OleInitialize`); the standalone runner already does so. Registration
ends when the last destination disappears or the surface stops.

`DragEnter` reads and retains the `CF_HDROP` filename list (not file contents)
for `onFileDragEnter`, keeping `QueryGetData` eligibility when `CF_HDROP` fails
to render at entry and reporting no URL while `CF_HDROP` is offered (unless
`CF_HDROP` yields no readable path and an inline image format is also offered).
Moves between destinations reuse the retained offer. When `CF_HDROP` is not
offered at entry, or yields no readable local file at drop, `DragEnter` and
`Drop` check `UniformResourceLocatorW` (`CFSTR_INETURLW`, NUL-terminated
UTF-16) with fallback to `UniformResourceLocator` (`CFSTR_INETURLA`,
NUL-terminated ANSI), bounded to `MAX_URL_LEN` characters plus NUL. Local
`file:` URLs (empty or `localhost` host only; remote UNC/SMB hosts are rejected)
are canonicalized to absolute `file:` URIs and delivered in `uris` alongside
`CF_HDROP` drags. When no readable local file is offered, encoded image formats
(`PNG`, `image/png`, `JPEG`, `image/jpeg`, `image/gif`, `image/webp` over
`TYMED_HGLOBAL` or `TYMED_ISTREAM`) and `CF_DIBV5` / `CF_DIB` (`TYMED_HGLOBAL`,
converted to PNG via WIC off the UI thread) are accepted and delivered in
`files` as `EventPayload::FileContents`, bounded to `MAX_PICKED_FILE_BYTES`;
oversized payloads report `PickedStatus::TooLarge`. `DragEnter` only queries
availability (`QueryGetData`) for image formats without reading their data, and
takes precedence over `http:`/`https:` web links filtered through
`nsh_core::platform::web_link` (plain-text formats are ignored, and an
unreadable or rejected URL does not accept the drag). When an inline image
format cannot be decoded on drop, a valid web link on the same drag is used as
a fallback. An unreadable single-file `CF_HDROP` or `file:` URL paired with
inline image data names the dropped image after that file's stem; otherwise it
is named `image-1.<ext>`. Normal drags with readable files and no image format
do not probe disk. NSH does not read `FILEDESCRIPTOR`/`FILECONTENTS` on Windows.
Enter and over callbacks convert screen pixels to client points and use
retained view hit testing, stopping at a modal root. Eligible targets
advertise Copy. Drop releases every storage medium with `ReleaseStgMedium`;
local-only drags keep `EventPayload::FileDrop` / `EventPayload::FileDropAt`,
while drags with links or image contents send `EventPayload::FileContents` (with
`pagePosition` on drop). Leave, drop, disablement and deletion clear the active
destination. Applications decide what to do with the URLs or image bytes;
receiving a drop does not itself open or transfer a file.

This implementation still needs compilation and Explorer drag verification on
Windows, including target switching, cancellation, modal isolation, directories
and non-ASCII filenames.
