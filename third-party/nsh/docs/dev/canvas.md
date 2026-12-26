# Canvas

- **Canvas** (`Canvas` from `nsh`, the `canvas` host element): an HTML Canvas 2D subset, recorded and replayed natively
  (`nsh_core::canvas`: `Drawing { ops, slots }`). `draw={(cx, { width, height }) => ...}` runs again when the signals it reads
  change (sizes come from `onLayout`). `CanvasRenderingContext2D`: state (`save` / `restore`, `globalAlpha`,
  `globalCompositeOperation`, line styles and dashes, shadows, `font` (CSS shorthand; besides `small-caps` it takes the
  number forms `tabular-nums` / `proportional-nums` / `oldstyle-nums` / `lining-nums`), `fontVariantNumeric` (CSS's
  `font-variant-numeric`, which HTML Canvas lacks: figures of equal width for changing values; kept apart from `font`,
  which does not reset it; CoreText feature settings on iOS, `Paint.setFontFeatureSettings` on Android, ignored by
  browsers), `textAlign` / `textBaseline`),
  transforms, paths (`arc`, `arcTo`, `ellipse`, curves, `rect`, `roundRect`), `fill` / `stroke` / `clip` (also of a `Path2D`,
  which takes SVG path data; arcs become cubics), `fillRect` / `strokeRect` / `clearRect`, `fillText` / `strokeText` /
  `measureText` (synchronous, through the engine's text engine: `width`, trailing white space included as in a
  browser: text engines lay a line out without it, so a text ending in white space is measured with a mark after it,
  less the mark; the line's `fontBoundingBoxAscent` / `fontBoundingBoxDescent` come from `canvas::line_extent` the
  first time a script reads one: `canvas/metrics.rs`), `isPointInPath` / `isPointInStroke`
  (synchronous too, answered in Rust without the platform: `nsh_core::canvas::point_in_path` replays what was recorded
  for its transform, current path and line style and tests the flattened path; after `draw` returned a kept context
  answers from everything it drew, so press handlers can hit-test the shapes; strokes take joins as round and ignore
  dashes; animated values count as 0, since JS does not see their current values), linear / radial / conic
  gradients, `drawImage` (all three forms, images by URI or asset: native canvases load them through their
  platform's image module, which rasterizes an SVG with `nsh_core::svg` and hands its bitmap to the canvas, as bytes no
  decoder reads fail; draw an SVG into an explicit destination rectangle, its raster is sized in the loader's own
  pixels; the web's draws what the browser draws; a missing destination size is the source's pixels over
  `CanvasImage::density`, the file name's `@Nx` as an `Image`'s, never the screen's scale, on every platform). Any number argument and colors may be animated values
  (`createAnimatedValue`, `interpolate`, ...): those become slots bound like style values (`AnimationProp::CanvasArg`) and the
  platform redraws on its own while they animate, without JS (only what they change on iOS and macOS: "Partial
  redraws" below). Deriving a node again (`interpolate`, `mul`, ... in a `draw`
  that runs again) gets the live node made by the same operation (`nsh-js` `animated.rs` `derived`, keyed by the
  decoded `AnimationOp`, as `nsh_core::element` does for Rust components): a redraw sends no new graph nodes and keeps its slots. A drawing travels in its own op (`Op::Draw`), recorded into
  a Rust list of its own (`nsh-js` `canvas.rs`): creating animated values while drawing pushes ops of its own. Each
  operation is one variant of `CanvasOp` / `PathOp` with `#[derive(JsOps)]` (`nsh_core::js::ops`): `#[op(code = CV_…)]` reads its fields in order
  (`OpArg`: numbers or animated values, paints, `Path2D` lists, string unions; an invalid color or font drops the
  operation, as in HTML Canvas), and `method = …, params = …` / `property = …, initial = …` describe the methods and
  properties that only record (`moveTo`, `fillRect`, `lineWidth`, ...): `nsh-js` makes them natively from these specs
  (`CanvasOp::methods` / `properties`) and their declarations are generated (`canvas::declarations`); what has logic
  (overloads, `roundRect`'s radii, `save` / `restore`, gradients, images) is written in `canvas.rs`. The core's decoder
  (`nsh_core::js::canvas::decode`) reads the recorded list. Recording costs: `docs/dev/performance.md`. iOS replays
  into the `drawRect:` context, keeping its own transform and path in view space; Android `CanvasPainter.java` interprets an `int[]` (`encode.rs`) for `CanvasBox.java` and offscreen renders. Not
  supported: `getImageData` / `putImageData`, filters.

**Cached shadow blurs (Android).** `Paint.setShadowLayer` makes Skia blur a mask of each shadowed shape every
time it is drawn, on the CPU (RenderThread on a hardware canvas), then upload it as a texture; Skia's own mask cache
is keyed on the shape's subpixel position, so shapes moving every frame (a glow on every falling note) blur and
upload every frame. A `CanvasBox`'s painter instead draws a fill's shadow from a blurred `ALPHA_8` mask in
`CanvasShadows.UI` (one cache for the UI thread, shared by every canvas): a miss fills the shape with a
`BlurMaskFilter` in software once, a hit draws the mask's bitmap in the shadow's color times `globalAlpha`, with the
paint's blend mode, then the shape without a shadow layer, the order Skia's shadow layer draws in. The blur matches
`setShadowLayer`'s: Canvas's deviation is `shadowBlur / 2` taken as a Skia radius (deviation `0.57735 r + 0.5`), in
the canvas's points scaled to device pixels, as is the offset; the drawing's transform is already in the path.
The key is the path in device pixels relative to its bounds' start (1/64 pixel), the fill rule, the deviation (1/16
pixel) and the quarter pixel the shadow's start (bounds plus offset) falls on (whole pixels from a deviation of 12):
masks land on whole pixels, at most an eighth of a pixel from Skia's. The offset is not rounded: Skia's shadow
layer translates by it and rasterizes the blurred mask at the subpixel position (Core Graphics rounds it, and the
Apple cache follows that). Stretchable bands (the same algorithm and constants as `canvas_shadow.rs`): a band of
the shape that only straight lines across it cross (a rounded rectangle's sides between its corners) casts the same
shadow farther than `pad = ceil(3 deviation) + 1` from its ends. Gaps between neighboring point coordinates join
into one band when the same lines (place and direction) cross both and nothing else touches the coordinate
between them, so a path starting or bending partway along a side does not split it; points inside the band move to
its start. A band longer than `2 pad + 1` by a whole pixel or more is shortened in the key to `2 pad + 1` plus a
whole number of quarter pixels (whole pixels for wide blurs, rounded half to even) chosen so its far end, counting
the start's own phase error, lands within an eighth of a pixel; points past it are keyed from the band's exact end,
so their 1/64-pixel rounding does not depend on the length. The mask is drawn in three slices with its middle row
repeated (unfiltered) over the whole pixels removed; across likewise, nine slices for both. Notes of one width but
any height then share one mask. Limits as Apple's (`canvas_shadow.rs`): 128 masks,
8 M pixels, the least recently drawn go first, but a miss does not push out a mask drawn in the last 250 ms (that
shape keeps the shadow layer); paths over 256 elements, masks over 1024 px a side (after shrinking) and other
shadows (strokes, text, images, gradient fills, composites other than `source-over` and `lighter`) keep the shadow
layer. `Caches` clears it under memory pressure. Offscreen renders keep shadow layers. Before API 28 a hardware
canvas ignores shadow layers on shapes, so a drawing whose shadows are all such fills (`shadowsFromMasks`) stays
on the hardware canvas, a shadow the cache refuses blurred for that draw alone; others replay in software as before.
`CanvasShadowsTest` covers the keys, bands and eviction.

QuickJS's `new Path2D(svg)` keeps the SVG source and parses it on the path's first use (a fill, stroke, clip or hit
test) into an immutable `Path`, cached and shared by the path's recording snapshots, copies and `addPath` segments; a
path that is never drawn is never parsed. A drawing using that SVG path alone keeps the same geometry; a composite
path (the SVG plus other operations) copies the cached segment into a new path for each drawing, without parsing the
SVG again. Animated path arguments still decode for each drawing, because their slot indices belong to that drawing.
The browser runtime's recorded SVG strings remain supported by the same decoder. This shares parsed geometry, not
platform drawing resources such as `CGPath`.

**Offscreen canvases** (`OffscreenCanvas` of `nsh`, `nsh-js` `canvas/offscreen.rs`; Rust:
`Painter::render` with `canvas::render::RenderOptions`). An object of a size of its own whose `getContext("2d")` is
a context recording as `<Canvas draw>`'s does (`new_recording`, never closed); `convertToBlob` decodes what it
recorded into a `Drawing` (the same `max_canvas_ops` limit) and pushes `Op::RenderCanvas` with a JS call number.
A `clearRect` covering the whole canvas under the identity transform, with no clip and no `save` open, starts the
recording anew (`offscreen.rs` `Reuse`; the browser runtime's `canvas.js` `track`, op 605 asking which property
values took effect): it keeps only the state HTML keeps across the clear, each property's last value that took effect
and the current path, so a canvas reused for many images neither replays earlier ones nor reaches the limit. The
transform counts as the identity until a call changes it (`translate(0, 0)` and the like do not) and again after
`setTransform` / `resetTransform` to it; nothing is dropped when the kept state reads an animated value or the path
was added under another transform. `width` and `height` are read-only, so there is no size reset.
The core (`core/canvas_render.rs`, `canvas::render`) checks the size against `MAX_SIDE` / `MAX_PIXELS`, takes the
screen's pixel ratio when no `scale` is given, and sends `Command::RenderCanvas` on the root to platforms whose
`Environment::canvas_render` is set (elsewhere it answers `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` at once); the
platform's `EventKind::CanvasImage` (`EventPayload::CanvasImage`) settles the promise with a `Blob`
(`JsHost::new_blob`). Request ids are unique in the process (an `AtomicU32`), not per core: after a hot reload the
platform may still answer the replaced core's render, which must not settle the new core's request of that number.
Each request has a deadline (`render::TIMEOUT`, 30 s) that rejects it with `ETIMEDOUT` and frees its slot of
`MAX_PENDING`; an answer after it is dropped. macOS (`nsh-platform-macos` `canvas/offscreen.rs`) loads the images the drawing names
through the shared loader, then replays it with `CanvasState::paint` into an sRGB `CGBitmapContext` of its own
(`nsh-platform-apple` `canvas_image.rs`, shared with iOS, as the ImageIO encoding is) on a
global queue, y down at `scale`, animated slots at 0, and encodes it with ImageIO. Every platform loads the
images first through its shared loader (one that fails is skipped with a warning) and replays the drawing with its
on-screen painter, so the image matches the canvas:
- iOS (`canvas/offscreen.rs`): `canvas::paint`, the code of `CanvasView`'s `drawRect:`, into a `CGBitmapContext` on a
  global queue, ImageIO; images wait in the `ImageLoader` under the root's id (`Mounter::image_loaded`).
- Android (`CanvasRender.java`): `CanvasPainter` on a `Bitmap` on one background thread, `Bitmap.compress`; the
  command is `encode.rs` opcode 55, the reply `Native.canvasImage` (bytes as a `byte[]`).
- Windows (`canvas/offscreen.rs`): the on-screen `record`ed command list drawn into a D2D bitmap of the UI thread's
  device (the painter's resources are that thread's), read back once a Direct3D event query polled from a thread
  timer says the GPU is done, so the UI thread never waits for it, encoded with WIC's PNG encoder on a thread.
- Linux (`canvas/offscreen.rs`): the Cairo `Replay` into an `ImageSurface` on the main thread (Pango text needs it),
  encoded by GDK (`save_to_png_bytes`) on a thread.
- GPUI (`canvas/offscreen.rs`): the tiny-skia `Replay` on a thread into one pixmap the size of the image (scratch
  pixmaps only for shadows and composites, sized to what they touch); text without outlines (emoji, color glyphs) is
  not in the image (`docs/dev/gpui.md`).
- Web (`web/nsh.js` `renderCanvas`): the on-screen `replayCanvas` onto an `OffscreenCanvas` (or a `<canvas>`),
  images loaded CORS-clean, `convertToBlob`, back through `nsh_canvas_image` with a status (`CANVAS_IMAGE`,
  `src/lib.rs` `CanvasImageStatus`: image, failed, too large); the browser runtime's `nsh` exports its own
  `OffscreenCanvas` (`web/browser/canvas.js`, op 604), apart from the browser's global one. Browsers cap canvases
  below the core's limits (WebKit on iOS at 16777216 pixels in all) and past them draw nothing instead of failing, so
  `offscreenCanvas` reads back one pixel drawn in the far corner before the drawing; a canvas that lost it, no context
  or the encoder's `RangeError` answers `TooLarge` (`docs/dev/web.md` "Platform services").

**Partial redraws.** While animated values animate, iOS, macOS and Windows redraw only the area the changed values
affect: `nsh_core::canvas::DamageScan` finds it from the recorded operations, falling back to a full redraw
(`Damage::All`) when it cannot bound the change, and the platform replays the whole drawing clipped to it, so the
pixels are those of a full redraw. iOS and macOS call `NshView::redraw_rect`; Windows adds the area to the view's
damage and redraws it over the kept back buffer (`docs/dev/windows.md` "Partial frames"). Linux rasterizes each
canvas into tiled textures (`canvas.rs` `Raster`) and
replays only the damaged area; Linux and macOS (`canvas.rs` `Prefix`) also keep what is painted before the first
animated operation, for long drawings; canvases macOS repaints often are replayed by Core Animation on its threads (`canvas.rs` `Cadence`)
(`docs/dev/macos.md`). A long drawing panned (and zoomed) as a whole by animated values is composited from tiles rasterized off the main
thread on macOS (`nsh_core::canvas::tiles`, `docs/dev/macos.md`): its pan and zoom replay nothing. macOS can split a small source-over animated suffix of a shorter drawing into its own
content layer, retaining the preceding picture between drawing changes. `DamageScan::painted_after` bounds all
suffix paints in the preceding state; unsupported or large suffixes keep the whole-canvas path. Unsplit canvases on
macOS also size their content layer to the 32-point-tile-aligned bounds from `DamageScan::painted_after` (and omit the
layer when `Damage::None`), skipping unshadowed `source-over` paints with constant transparent colors or zero
`globalAlpha` so stacked per-mark canvases do not allocate full-view backing stores.
On Linux, a canvas out of sight (outside a clipping ancestor or the window) is not
drawn until it comes into sight: its animations ask for no frames. On Android (`Mounter.heldCanvases`) the animated
values of a canvas out of sight (its parent not shown or wholly off screen) reach its painter without invalidating it,
as a bound look out of sight is held: HWUI draws a window frame for any view invalidated, seen or not. The canvas
draws once before the frame it comes into sight in (the held values' pre-draw listener). Android, the web runtime and the GPUI backend (which rasterizes the drawing, text outlines
included, with tiny-skia into a pixmap in device pixels: `nsh-platform-gpui` `canvas.rs`) still redraw the
whole canvas. Android's replays keep the path of each fill and stroke built of the same elements as the last
replay's there (`CanvasPainter.stable`): Skia draws a curve's fill or a stroke from a coverage mask it rasterizes on
the CPU and uploads, and keeps that mask only for a path it has met before (by its generation), so a canvas redrawn
for an animated value alone does not rasterize its unchanged curves again. A path holding just one whole, unrotated
circle or ellipse is drawn as an oval, which Skia draws without a mask. A replay maps its points in Java
(`State.map`, nothing under the identity) and copies a blank paint: `Matrix.mapPoints` for one to three points and
`Paint.reset` were native calls worth a third of a replay. From API 29, a canvas whose animated value
changes replays only the operations from the first one that reads an animated value (`CanvasPainter.paintSuffix`)
over a `RenderNode` holding those before it, recorded again only when the drawing, its size or an image changes
(`CanvasBox.drawSplit`). It splits where no save or clip is open and from where everything draws `source-over`,
without shadows; composite operations before the split make the node a layer of its own (up to a million pixels),
which hwui then keeps instead of drawing the drawing's layer again on every frame. Numbers:
`docs/dev/performance.md`. The web runtime redraws a canvas once per display frame (`web/nsh.js` `drawSoon`): the
batches between two frames (pointer moves, a stream of updates, each a task of its own) only mark it, and
`requestAnimationFrame` replays the last drawing before the paint. A change made in a frame (an animated value the
engine's `nsh_frame` steps) draws in that frame, and a shader's picture (`paintHost`) draws the pending ones first.

Windows also omits a `source-over` paint whose current values cannot change a pixel before it builds the geometry,
lays the text out or looks the bitmap up: zero `globalAlpha` (the shadow's alpha is multiplied by it, so it hides
even a configured shadow), a transparent solid or animated color, an empty or degenerate gradient, and an image at
zero alpha. A configured shadow keeps a transparent foreground on the regular path; `clearRect`, clipping,
save/restore and other composite operations are untouched. The decision is read while recording, so a recorded list
paints again once its values become visible.

Windows also classifies a drawing's animated-slot dependencies once (`canvas.rs` `DamageIndex`): each painting
operation records the slots that can change its pixels (its own operands, the current path and transform sticky from
where they were built, and the alpha, paint, line width and dash state it paints with). A changed slot that no
operation reads returns `Damage::None` without a scan, and a slot that cannot move, resize or re-ink geometry (an
animated alpha, color or dash offset) reuses the per-slot area `DamageScan` computed, which cannot differ before and
after the write. Everything the core cannot bound keeps the original full scans: slot-driven transforms, paths, line
widths, dimensions, text positions or image destinations, a slot-dependent clip, `clearRect`, and any composite
operation other than `source-over`. The index is made only once a drawing outlives a frame, so a scene recorded
every frame (a dragged card) keeps the full scans rather than paying for an index it cannot reuse.

**Blurred shadows on macOS and iOS** (`nsh-platform-apple` `canvas_shadow.rs`). A solid `source-over` or `lighter`
fill with a blurred shadow draws its shadow from its coverage, which Core Graphics blurred once into an 8-bit mask,
cached per thread (128 masks, 8 M pixels; one drawn in the last 250 ms is not evicted for another), instead of
blurring it on the CPU per draw. The mask is painted with the shadow's color times the shape's alpha, its pixels
never color converted, where a colored image is converted at each draw into a context of another space and depth
(Core Animation's backing stores are 16-bit in the display's space: four times the cost of an 8-bit sRGB
destination). Into a bitmap (offscreen canvases, tiles) it is a clip to the mask and a fill, the cheapest there; into
a layer's context it is drawn as an image mask: a layer that draws asynchronously records a display list that Core
Animation's accelerated renderer plays, where each clip and fill is a render pass of its own (160 of them took six
times a frame, measured through a window's `CALayer`), and an image mask costs what a colored image does.
Colors are thus not in the key: the path in device pixels to 1/64 px from its bounds, the blur, the fill rule and the
quarter pixel the shadow starts in (the whole pixel from 24 px of blur); the mask lands on whole pixels, moved by the
shadow offset rounded to whole device pixels as Core Graphics moves its own shadows. Shapes that differ only in the
length of straight sides share one mask: a band of the path crossed only by straight lines across it (a rectangle's
or rounded rectangle's sides between the corners; points partway along them do not split it) casts the same shadow
rows all through it but near its ends, so a band longer than `2 pad + 1` (`pad = ceil(1.5 blur) + 1` px, three of
Core Graphics' deviations, which are half its `blur`) by a whole pixel or more is shortened in the key to that length
and whole quarters of a pixel chosen so the far end, the start's rounding counted, lands within an eighth of a pixel
of its place (from 24 px of blur whole pixels, the start's rounding not counted: a wide blur hides the half pixel, and
a falling note keeps one length rather than alternating between two). Each length drawn gets a mask of its own (512
masks, 8 M pixels, evicted as the blurred ones), its bytes copied from the shortened mask with the band's middle row,
or column, repeated over what was removed, and is painted as one mask while it stays; past those limits the shortened
mask is painted in slices, the middle ones stretched unfiltered (nine for a rectangle), which costs about twice as
much. Masks not drawn for a second go: canvas replays sweep every thread's cache at most every 250 ms, with shadows or
without, so a glow turned off gives its memory back; memory pressure and the app going out of sight
(`trim_on_memory_pressure`, `trim_background_caches`) empty them. Notes of many lengths and colors thus blur once
per phase, and paint one mask each a frame. Android's canvas (`CanvasShadows.java`) keys and slices shadows the same
way, without counting the start's rounding. Strokes, text, images, gradients, other composites, paths of more than
256 elements and shadows larger than 1024 px a side once shortened keep Core Graphics' own blur.

Rust components record drawings with `element::Painter` (the same operations; `docs/dev/components.md`), paint with the
canvas view's paint properties (`Painter::fill_style_from_view` and the like: `Drawing::view_paints` names the
operations whose value is the view's `fill` / `stroke` / `strokeWidth` / `strokeDasharray`, which the core resolves,
inherited from the views around as CSS inherits them and `currentColor` the view's text color, and sets into the
drawing it mounts, `Drawing::painted`; a change of those properties, the canvas's or a view's around it, sends the
drawing again, so no platform knows of it), fill a shape with the canvas view's background
(`Painter::fill_background_from_view(area)`: its `backgroundColor` and `backgroundImage` gradients, the app's `bg-*` /
`bg-linear-*` classes, positioned over `area` as over a box of that size and shown only where the path fills, as
CSS's `clip-path` shows a box's background; the core expands it into fills with `CanvasGradient::from_css` and mounts
the view without its background, so the background is drawn once, inside the shape), measure text
with `measure_text(font, text)` and `text_metrics(font, text)` (its width and the font's ascent, descent and line
height, from the first line the core's text engine lays it out in: `canvas::line_metrics`), and hit-test what a painter recorded with the same
`point_in_path` / `point_in_stroke` (`Painter::is_point_in_path` / `is_point_in_stroke` for the current path,
`path_contains` / `stroke_contains` for a `Path`; animated values count as 0 there too).

The drawing format is documented in `crates/nsh-core/src/canvas.rs`.

**SVGs** (Rust components: `element::svg(src)`, `Svg`, in the prelude; `src` an `ImageSrc`, as `image`'s:
`asset!("icon.svg")`, a URL, a file, or `ImageSrc::svg_markup(text)`). An SVG document drawn as authored, in
its own colors, as an `<svg>` written inline in a web page: a canvas whose drawing `nsh_core::svg::drawing`
(feature `svg`) records from usvg's tree (paths, solid colors, linear and radial gradients, opacity, groups and their
transforms, stroke properties, clip paths, blend modes as composite operations), so every platform replays vectors
at its device pixels and an icon is sharp at any size and scale (an image of an SVG is a raster: Linux draws one at
its view's size bucket, Windows and GPUI one at `svg::OVERSAMPLE` per point and scale it). Its bytes come through the
shared image loader (`images.md` "Loading and memory": dedup, L3, the disk cache for remote ones; the engine gives the
core its assets, access policy and disk cache with `Core::set_image_context`), and the document is parsed once per
source key on a decode thread (`svg/drawings.rs`) and kept in the image budget, costed by its operations, leased while
an element shows it and shared by every size. Inline markup, and a drawing in memory, show in the first frame; another
source draws nothing until it loads (an `svg()` of a static source re-renders nothing: its drawing is a signal the
canvas reads). `currentColor` is the canvas view's text color (`color`, inherited), so
`stroke="currentColor"` icons follow the theme and `text-*` classes: usvg resolves `currentColor` while it parses, so
the root gets a `color` of a color the document does not write (where it sets none itself) and the paints of that
color become `ViewPaint::FillCurrentColor` / `StrokeCurrentColor`, which the core resolves as it resolves the other
view paints (and sends again when the text color changes). The drawing is in the `viewBox`'s coordinates (usvg's
mapping onto the SVG's size undone) after one `ViewPaint::Fit` (`canvas::ViewBoxFit`): the core maps the view box
onto the canvas's box by `preserveAspectRatio` (`xMidYMid meet` by default; an SVG without a `viewBox` scales as an
image of its size) and sends such a drawing after the round's layout, and again when the layout gives the canvas
another size (`Core::send_fitted`). The canvas lays out as an image: at the SVG's `width` × `height` (else its
`viewBox`'s size) where its style sets no size, keeping that ratio where it sets one side (`LeafContext::Image`).
A component canvas recorded with `Painter::fit_view_box` and `CanvasView::scale_by_font_size` (`Prop::CanvasFontSize`, used by `TextView` formulas) scales that natural size by the canvas's resolved font size and its enclosing text's font scale (`Core::sync_font_sized_canvases`).
What a canvas has no operation for is drawn as near as it can be: a group's opacity multiplies its shapes' (exact
where they do not overlap), a clip path of several shapes clips to them as one path, gradients pad
(`spreadMethod` aside) and a gradient stop of `currentColor` is black; masks and filters are left out (what they
apply to is drawn as it is) and a pattern paints nothing (each logged); `<text>` and `<image>` are not drawn. The
web runtime, without the feature, shows it as an `image()` of a `data:` URI, contained in its box, where the browser
draws it and `currentColor` is black.

**Nodes** (Rust components). A drawing can name parts of what it draws as elements of their own
(`Painter::node(CanvasNode::new(bounds, role, label))`, with `test_id` and `selected`): a grid's cells, a chart's bars.
They are the canvas's children to assistive technologies and UI tests, at their bounds in the canvas, with their role,
name, test id and selected state (`Drawing::nodes`, sent with the drawing). A press on one is a press at its center, as
a pointer there makes it: it goes to the view under that point that takes presses, so a canvas drawn over the view that
handles presses (`pointerEvents: "none"`) keeps working. The GPUI backend makes them AccessKit nodes (`access.rs`
`canvas_nodes`, no actions of their own) and the headless driver views of its model (`label:`, `text:`, `id:` and
`role:` find them, `press` presses under them, `Screen::selected` reads their selected state as it reads a view's);
the other backends do not show them yet.

The test model skips hidden subtrees when finding the view under a node and follows visible overflow until a
clipping view stops it. Headless touches carry the node's center in root and target-local coordinates. A real
host's agent keeps the center relative to the canvas (`Scene::canvas_node`, `SceneQuery::CanvasNode`), brings
that point into view, and presses it at the canvas's native position.
