# Scrolling and lists

- **Android sheet detents**: a vertical `ScrollBox` inside a bottom `Sheet` with movable detents keeps the drag.
  Its native pre-scroll gives upward motion to the panel until its largest detent, and downward motion to the
  panel only after the content reaches the top. The pre-scroll reports both the consumed distance and the
  scroll view's window offset as the panel moves. The panel's existing pan end settles it; scroll momentum stays
  in the scroll view.

- **A resize keeps what a scroll view shows** (`core/resize_anchor.rs`): as a browser's scroll anchoring, in the layout
  after a change of the viewport a plain vertical scroll view past its start scrolls by as much as the first view it
  shows moved, with a `ScrollBy` in the same batch, clamped to its content. Text above the viewport wrapping onto more
  lines moves nothing on screen, through a window's drag and when text that waited catches up (`docs/dev/text.md`).
  Lists keep their rows themselves.
- **A component keeps what its scroll view shows** (`ElementRef::scroll_by`, `Command::ScrollBy`, doc-hidden): a
  component that moves what is above the rows the user sees (a row above the top one changes its size) asks the same
  relative scroll. The core resolves it in `commit.rs` through `ask_outer` (the asks of a commit sum, one
  `MountItem::ScrollBy`), so no platform sees the command and a drag, a glide or an animation going on moves along;
  a `ScrollTo` ends them. The scrolls of one commit reach the platform in the order they were asked: a `ScrollTo` sends
  what was asked before it first, so a relative scroll then an absolute one ends at the absolute one, and an animated
  `ScrollTo` after a relative one starts from the moved offset.
- **Content extent** (`scroll_extent` in `core/text_measure.rs`): a scroll view's content size is its content's own extent along
  its axis, below the viewport too, with the view's borders at both ends: the platforms scroll it in the view's whole
  frame. A platform adds its own insets around the viewport (iOS's bars under a large
  title), so a floor there would leave it a range to scroll over content that fits. The cross axis keeps the
  viewport's length, which the content spans, except in a zoomable view with `centerContent`: there the content's own
  extent on both axes is what every platform centers (an image narrower than the viewport).
- **Programmatic end scrolls**: `scrollToEnd` resolves in the core to the end of the content's zoomed extent plus
  its trailing inset, clamped at the negative leading inset, and keeps the cross-axis offset.
- **Scrolling**: `pagingEnabled`, `snapToInterval` / `snapToOffsets` / `snapToAlignment`, `disableIntervalMomentum`,
  `decelerationRate`, `scrollable`, `bounces`, `contentInset`, `scrollbarInset`, `fadingEdgeLength`, `contentOffset`, `keyboardShouldPersistTaps`
  (`never` / `handled` / `always`), `onScroll` (+ `scrollEventThrottle`; coalesced per turn, with
  pending movement flushed before the same view's subscribed drag, momentum and scroll-end events), `onScrollDragStart` /
  `onScrollDragEnd`, `onMomentumStart` / `End` (a glide caught by a new drag ends with `onMomentumEnd`). `scrollsToTop`
  (default true) is UIKit's: a tap at the top of the window scrolls the scroll view under it to its top; `false` turns
  that off for it (a chat thread that keeps the reader's place). iOS and Mac Catalyst only. `scrollbarInset` keeps
  the indicator clear of bars floating over the view (`ScrollBehavior::scrollbar_inset`): iOS sets its indicator
  insets, the other platforms and the built-in bars keep their track within it, and the keyboard's room is added at
  the bottom where the platform avoids the keyboard. On Android an all-zero inset keeps the earlier track (within
  `contentInset`), since the bridge cannot tell it from an unset one. `fadingEdgeLength`
  (`ScrollBehavior::fading_edge`) fades the content, never the indicator or the built-in bar, at the ends of the
  scroll axis: every platform draws `nsh_core::scroll::fading_edges` (the strength grows with the content beyond an
  edge, as Android's fading edges do, and a length is held to half the viewport). Snapping is decided
  by `ScrollBehavior::snap_target` (core) on iOS and its Java port on Android, from the release offset, the projected glide and
  the velocity. Lists report committed content-size changes through `onContentSizeChange` (`{ size }`, Rust
  `List::on_content_size_change(|size: &Size<Points>| ..)`), raised at most once per commit from
  `Core::flush_list_content_sizes` and deferred while immediate `list_binds` or `awaiting_renders` are pending so
  transient `estimatedItemSize` totals are not exposed. Lists scrolled past their start keep the visible rows in place when items are inserted above them
  (`splice`) or rows above them are measured (`measured`), as a browser's scroll anchoring does, anchored on the first row
  that starts in the viewport (a row the viewport's start cuts through counts as above it, `ListState::reading_anchor`; for measurements only while it was never
  measured, since a row on screen is measured when it first shows); at their start the rows that arrive
  show, unless the list loads pages at its start (`onLoadMoreAtStart`: the page it prepends keeps the rows in place there too). Keyed changes
  (`keyExtractor`, or item identity; Rust's `.keys`) are matched row by row (`nsh_core::list_diff`, the core's
  `ListState::reorder`): a row that stays keeps its cell, its content and its measured size wherever it moves, and so
  do the rows a moved row passes (a window of rows that slides, an item sorted to the top); only new keys need cells.
  The visible rows stay in place, anchored on the first of them, from that row, that kept its order.
- **Rust row lifetimes**: before a cell's queued computations run, the reactive runtime settles its list's bound count
  and keys. Removed cells are disposed before their computations start; retained cells read their updated
  positions. Nested lists settle the outer list first, even when the inner list's own rows did not change.
  This also applies to components built on Rust lists, such as `Tree`. The scheduler does not pre-settle
  list structure on direct memo reads in a running handler or effect. A computation that itself changes the
  list and then reads `Position::index()` may still dispose itself while running; this ordering covers queued work only.
- **Input**: fingers (and pens) drag scroll views; on the desktop backends and the web the mouse never does (dragging
  the content is a touchscreen's way to scroll): it scrolls with the wheel, the touchpad, the keyboard and the
  indicator (a scroll bar), and its drags are the app's (pans, responders, text selection). On Linux, Windows and desktop Web, the indicator shows while scrolling or when the pointer reaches its draggable thumb;
  moving over content leaves its visibility and fade timer unchanged. macOS follows the system's scroll-bar
  visibility preference (`WhenScrolling` suppresses content-hover reveal, and a press grabs the overlay thumb only
  while it shows, so a hidden one never takes clicks from the content under it, #5209). `scrollbar={false}` hides the
  indicator on either axis (the platforms' `scroll::config`; on the web `barShown`, in the desktop idiom): a mouse
  without a horizontal wheel moves a horizontal view with Shift + wheel, with the vertical wheel where nothing
  around it scrolls vertically (`scroll_target`), and with the keys. A notched wheel moves as the platform's (at once
  on macOS and Linux, a short glide on Windows) unless the view sets `smoothWheel`: then each notch glides on
  Chromium's curve (`nsh_core::scroll::wheel_glide`; `wheel_smooth` for the shared backends, macOS's `scroll.rs` for
  its own), a run of notches one motion, except where notches step through snap points or pages, zoom, or the system
  reduces motion. `wheelMomentum` glides them with momentum in its place, under the same conditions (`Glide::notch`):
  a notch moves part of its way at once and decays over the rest, a run's speed lengthens its notches (`FEELS`), and
  a fast run coasts on for a time at its speed (`COAST_*`), critically damped, so the speed only falls after the last
  notch; a turn drops what is left, and a pause (`RUN_GAP`) starts a new run. Speeds and a run's length are in notches,
  not points, so a slow wheel goes line by line however long a line is (a tenth of a window on Linux, `wheelLineHeight`
  anywhere). Each backend hands the glide how many notches an event turned and when (`Notches`: the event's own time,
  except on GPUI, whose events have none); the parts a high-resolution wheel sends count once they add up to a notch.
  `wheelLineHeight` sets a wheel line's length in points instead of the platform's (each backend hands `wheel_line`
  its own line). iOS, Android and the web ignore all three: their scroll views are the system's and the browser's,
  whose wheels already scroll as theirs do. With a
  mouse alone, pull to refresh needs a touchpad that rubber-bands (macOS): apps offer another way on the desktop.
- **Diagonal touchpad scrolls**: a scroll view scrolls along one axis, so a gesture over one in another across it
  (columns in rows, a code block in a page) goes to two. The first view (`scroll_target`) keeps its axis to the end of
  the gesture; `nsh_core::input::CrossScroll` gives the other axis to the innermost view that was under the pointer
  when the gesture began, scrolls that way and can move, once the fingers move there by half as much. A scroll that
  drifts by less moves nothing else, and views that snap, page or zoom never share a gesture (`pans_freely`). Each
  view begins, glides and ends by itself, and fingers resting on the touchpad stop both glides. So components leave the
  wheel to their scroll views instead of listening to `onWheel`, which would take it from the page around them. Linux,
  Windows, macOS and GPUI; mouse notches go to one view, and iOS, Android and the web scroll as the system and the
  browser do.
- **Scroll bars of the app's own** (`nsh/base`'s `Scrollbar`, `docs/dev/components.md` "Scroll bars"): a view the
  app places that names a scroll view or a list (`scroll={ref}`), with its look (`class`, `thumbClass`) and `mode`;
  the target's own indicator off with `scrollbar={false}`. It follows the target through the core
  (`element::watch_scroll`: the offset every platform reports, the content size the layout sends), so it
  works on every backend, and scrolls it with `ScrollTo`. With an app theme (`Scrollbar.setTheme`) or a view's own
  (`scrollbar={{ … }}`) the core draws one over every such view in place of its indicator (`ScrollConfig.replaced`);
  `docs/dev/components.md` "Scroll bars".
- **Carousels** (`nsh/base`'s `Carousel`, `docs/dev/components.md` "Carousels"): a horizontal or vertical scroll view
  whose `snapToOffsets` are its slides' laid-out starts, with `disableIntervalMomentum`; the slide is read where the
  scroll comes to rest (`onScrollEnd`) and discrete changes are `ScrollTo`s.
- **Content container** (`<Scroll>`): `contentStyle` / `contentClass` are the renderers', each with a
  `scroll_content` (QuickJS' in `nsh-js`'s `dom.rs`, the browser runtime's in `nsh-platform-web`'s `browser/dom.rs`;
  a change to one goes to both): the first one set makes a view the scroll view's children move into (also the ones
  already there; later inserts and removals go to it), and styles it. The core lays a scroll view's children out in
  the scroll view itself, so without it nothing changes (no extra view).
- **Zooming** (`<Scroll>`, not lists): `maximumZoomScale` above `minimumZoomScale` makes the content zoomable; `zoomScale`
  zooms when it changes, `bouncesZoom`, `zoomable`, `centerContent` (content smaller than the viewport is centered);
  ref `zoomTo({ scale, x, y, animated })` (content point `x`, `y` in the middle); `onScroll` reports `zoomScale` and the zoomed
  content size. A first `zoomScale` is a zoom command, and the platforms zoom only a view their behavior item made
  zoomable: a scroll view made after layout (culled until then, such as a pager's page) sends its behavior with its
  creation, before the commands of that round. iOS: the children live in a `NshZoomView` (`zoom.rs`) that UIKit scales
  (`viewForZoomingInScrollView:`), its bounds the unzoomed content size, so the core's frames stay valid; when a zoom
  ends, texts and canvases are drawn again at the zoomed resolution and images that need no download decoded again at
  their zoomed size (`Mounter::sharpen_zoomed_images`; one from a file or the app only once it is in sight, after the
  zoom or after a pan of the zoomed content). A zoom command sets the scale and then the offset (in a `UIView` animation when animated), not `zoomToRect`:
  along an axis where the zoomed content fits the viewport the offset rests at the start, where the zoom view's position
  centers it, while `zoomToRect` pins it to the content's end less the viewport, which moved centered content off its
  place by the margin again. UIKit reports the end of a zoom only after a pinch or its own zoom animation, so a zoom
  command ends its zoom itself, once the scale is set or when its animation ends. Android has no zooming scroll view:
  `ScrollBox` switches to its `ZScroll`, which scales the
  content around its top left and scrolls both ways itself (ScaleGestureDetector around the focal point, panning with any
  number of fingers, OverScroller flings, rubber bands past the edges and the zoom limits). Pinches start only after
  Android's minimum span (about 27 mm between the fingers). Once a zoom, a pan or a glide comes to rest, the images
  in sight that need no download are decoded again at the size they show at (`Mounter.zoomRested`); texts and canvases are drawn at it on every frame. In a pager, as UIKit's nesting does: a `ZScroll` with
  content to pan keeps a scroll view around from intercepting until its drag passes the slop, then keeps the drag if it
  has content that way and leaves it otherwise; panning into an edge, it hands the rest of the drag to a scroll view
  around that can go on (the next or previous page). The web does the same with its own touch pans (`chainDrag` in
  `nsh.js`, `docs/dev/web.md` "Zooming"). macOS: the scroll view's container's bounds are its frame over the
  zoom scale (AppKit shows it as the container layer's scale, and hit tests and converts the zoomed children), committed
  on every move; the offset is UIKit's zoomed `contentOffset`, along both axes; trackpad pinches and Control + wheel zoom
  the innermost zoomable view around the pointer (`scroll.rs`'s `pinch`), wheels and trackpads scroll it both ways, and
  texts and canvases are drawn again at the zoomed resolution when a zoom ends, and the still images in
  sight that need no download are decoded again at their zoomed size, then and when a pan ends (`image::sharpen_in`); a
  zoom raises none past about 64 MiB of pixels.
  GPUI: the zoom is `nsh_core::scroll`'s
  (`ScrollState::zoom`, offsets along both axes, `pinch`, `zoomTo`), on for the backends that set
  `ScrollState::can_zoom` (GPUI, Windows and Linux); the children are drawn scaled by the zoom (`ViewState::child_matrix`,
  which hit tests follow), glyphs at the zoomed size every frame. Windows draws, hit tests and exposes to UI Automation
  through the same matrix (`ViewState::child_place`); Linux puts the zoom in each child's GTK allocation transform, which
  its picking, conversions, accessibility and snapshots follow, and draws scaled children without clip culling. On
  Windows and Linux, two fingers, a touchpad's pinch and Ctrl + wheel zoom the innermost zoomable view around the
  pointer. Zoom reports go to the core (`EngineControl::zoom`).
- **Nested horizontal scroll views on iOS** (a table's columns in a page of a pager, `scroll_handoff.rs`, the rules in
  `nsh_core::scroll::handoff`): a drag on the inner view moves it while it can; one that reaches its edge moves the
  nearest horizontal scroll view around by the rest, and turning back moves that one back to where it was first, then
  the inner one again. Without room around, the inner view keeps the drag and rubber-bands. On release the outer view
  animates to where its own fling would end (`ScrollBehavior::snap_target`: its page) and reports the drag as its own
  (`onScrollDragStart` when it first moves, `onScrollDragEnd`, `onMomentumStart`, `onMomentumEnd`, `onScrollEnd`).
  Android does the same in `ScrollBox.claim`, for vertical nesting too. iOS leaves vertical nesting to UIKit, and the
  desktops and the web keep a gesture on the view it started on, as their systems do.
- **List** props: `each`, `estimatedItemSize`, `numColumns` (both may change while the list shows: the first visible item keeps its place, `ListState::visible_anchor`; a change of columns remembers it in `columns_anchor`, so resizing back and forth does not drift), `inverted` (chat: item 0 at the bottom, starts at the end and keeps its
  distance from the end as content changes; with `onLoadMoreAtStart`, only while at it, the visible rows when scrolled away), `maintainVisibleContentPosition` (`autoscrollToBottomThreshold`: a list
  that is not inverted follows its end while within that distance of it, `ListState::anchor_end`; scrolled up, growth
  below the viewport moves nothing; Rust components: `ListLayout::follow_end`, on their own lists and the lists they place; with
  `animated` (`ListLayout::follow_end_animated`), a step of the end of a quarter viewport or more at once is left to an
  animated scroll to the end, pinned like `scrollToEnd({ animated: true })` so `follow_pin` retargets it as the content
  goes on growing and the user's drag ends it; smaller steps, a step of the list's own resize (`ListState::resized`: its cells' cross size or its viewport changed, rows reflowing), and every step while that scroll is in flight, are not
  `anchor_end`'s, `ListState::take_animated_end`), `alignment` (`bottom`, GPUI's `ListAlignment::Bottom`: rows in reading order, opens at the end with no scroll command to pin, follows it within `follow_end` or a point's rounding, `ListState::anchor_end`; it waits for an appended last row's measurement the window will reach, so one scroll lands on its real size; short content lies at the bottom, `ListState::leading`), `stickyHeaderIndices` (one column, not inverted) + `stickyHeaderOffset` (where they stick: the core subtracts a number from the sticky ranges, so platforms pin as they do without one; an animated node rides along in `StickyCell::offset`, `ListState::sticky_node`, and the platforms add its value as they pin), `header` /
  `footer` / `empty` / `separator` (a component, called once and untracked, or an element; a signal or memo, as `<If>` and `<Each>` are, is the slot's insert's to track: `slot` in `nsh-js` `list.rs`, `web/browser/list.js`), `contentStyle`
  (padding and gaps, numbers; `alignItems`: `stretch` (default), `flex-start`, `center` or `flex-end` on the cross axis) /
  `contentClass` (`p-*`, `gap-*`, `items-start` / `items-center` / `items-end` / `items-stretch`), `initialScrollAtEnd` (opens at the end before the first frame, keeps it while rows measure, and takes precedence over `initialScrollIndex`; short content stays at the top), `initialScrollIndex`, `onLoadMore` + `loadMoreThreshold`,
  `onLoadMoreAtStart` + `loadMoreAtStartThreshold` (below), `onPrefetch` (below), `onViewableItemsChange` +
  `viewabilityConfig` (`viewportInset` clips only the viewability viewport along the scroll axis, before `itemVisibleThreshold` / `viewAreaCoverageThreshold` / `minimumViewTime`), `keyExtractor`,
  `refreshing` / `onRefresh`, `refreshIndicator`, `pullValue`, `scrollValue`. Every other prop (`testID`, accessibility, `class`, `onLayout`, touch
  props, ...) goes to the scroll view as on a `<Scroll>` (`list.rs` `OWN`: the names are read once, when the list is
  made; their values follow their getters, in one effect but for an element, a `tooltip`'s: `docs/dev/elements.md`). Positions, columns, sticky travel and viewability are all computed in the core; sticky cells
  are pinned natively on every scroll (`MountItem::StickyCells`: a pinned cell anchors the two-dimensional content
origin, while an ordinary one translates by `clamp(offset + value - start, 0, end - start)` along the scroll axis,
`value` the cell's animated offset or 0);
  cells with an animated offset are pinned again on the animation graph's frames too (the desktops' `Animator::sticky_views`,
  iOS's `apply_animations`, Android's output code 15, the web's `sticky-offset` output), so they follow a moving bar
  while the content stands still;
  the web, whose scroll events trail the browser's scrolling by a frame, puts each in a track spanning that travel
  instead and lets the browser's `position: sticky` keep it pinned (`nsh.js` `op_sticky`).
- **Scroll ownership while following the end** (`ListState::ownership`, `scroll_lifecycle`): a list that follows
  its end (`maintainVisibleContentPosition`, or `alignment="bottom"` without a threshold using its 2 pt slack)
  mounts the scroll lifecycle events for itself — `Node::mounted_events` adds `onScrollDragStart`, `onScrollDragEnd`,
  `onMomentumStart` and `onScrollEnd` to the mask of a `watches_scroll_ownership` list, and the core consumes them
  before JS (`dispatch_event`: the event reaches JS only when JS subscribed to it). A drag (`Dragging`) owns the
  scroll until it ends, and the release stays owned (`Settling`) until `onScrollEnd`, so the platform's own
  momentum and bounce never race a follow `ScrollBy`; a `Settling` quiet for 500 ms without an offset report heals
  to `Idle` in case `ScrollEnd` never comes, and `moved_to` refreshes that clock so a long fling stays owned to
  rest. While the user owns it, `anchor_end` keeps recording the end it did not follow, so growth past the
  threshold during the hold stays unfollowed on release. `scrollToEnd` takes the scroll back even mid-drag;
  `scrollTo` / `scrollToIndex` only end a settling release (`ListState::command_scrolled`). A `ScrollEnd` that
  arrives under a new drag (a late `didEndDecelerating`, a programmatic scroll ending with a finger down) is not
  the new drag's end, and discrete wheel notches and key scrolls are not drags: their short animations simply
  settle, and the next growth within the threshold follows. Above-viewport anchoring (`kept`) and `inverted`
  lists are untouched, and `viewport="parent"` lists never watch — the view around them owns the drag.
- **Loading at either end** (`ListState::update_window`, which returns the `Edges` to raise; both raised by the core):
  `onLoadMore` fires once per item count when the viewport comes within `loadMoreThreshold` viewports of the end (also
  where the list opens: a first page shorter than that asks for the next). `onLoadMoreAtStart` is its counterpart at
  the start (item 0's side: the top, the bottom of an inverted list), for a list opened at an old item that loads
  what comes before it (a chat's newer messages). It fires when the viewport comes within
  `loadMoreAtStartThreshold` viewports of the start, once per approach: again only after the viewport left that
  zone, or when the count changed while it stayed there (a page that did not fill the zone). Never where the list
  opens: only once the user scrolled it (an offset report that is not a pending scroll's, beyond a point of
  rounding) or a scroll command moved it (`initialScrollIndex`, `scrollToIndex`, ...; `ListState::pin`), so a list
  opening at its newest item asks for nothing, and one opening at item 2 with `initialScrollIndex` does. The page
  the app prepends keeps the visible rows in place (`splice`, at the start too), so the list leaves the zone and the
  next approach fires again. The `onLoadMoreAtStart` listener also opts an inverted list
  into what that needs (rule 4 of `compatibility.md`: inverted lists without it behave as before): it keeps its
  distance from the end (the bottom) only while it is at its start, where item 0 shows (a chat's new message);
  scrolled away from it, a splice or a measurement before the viewport keeps the visible rows in place as on other
  lists (`ListState::loads_at_start`, `keeps_visible_rows`; `measured` returns what cancels `anchor_end`'s scroll).
  There a measured row that changes size again and ends below the viewport's top (the newest one cut by the bottom,
  a reply streaming into it, or one whole in view) keeps its top, as rows read from their top: the rows above it stay
  and those below it move, as in a list that is not inverted; a row measured for the first time (scrolled in at the
  top) and one the top cuts through grow upwards, keeping the rows under them.
- **Prefetch** (`ListState::prefetch`, raised by the core for lists that listen): after a window update, the
  6 rows (`PREFETCH_LOOKAHEAD`) just past the render window in the direction of travel (the sign of
  `ListState::lead`; towards the end until the user scrolls back) less the rows the last lookahead held, as
  `onPrefetch({ first, last })` item ranges, at most two (a lookahead grown on both sides). The list keeps only the
  last lookahead and the count it was taken at: an idle list reports nothing, a row that leaves and comes back is
  reported again, and a change of the items starts over. The event goes out with the commit's other events, after its
  batch, so it never delays the frame that scrolled; the core knows nothing of images or text, the app warms them
  (`Image.prefetch`).
- **Spare list cells** (recycled cells without an item) keep their last row. The core hides them (`Core::set_spare`:
  `visibility: hidden` and `accessibilityElementsHidden`) when they lie in the render window or overlap the bound
  item window (including folded overscan near an end), were never placed, were laid out again while unbound
  (cross-axis resize or style/content changes inside a left-behind cell whose mounted frame is no longer up to date),
  belong to an inverted list whose content length changed (shifting inverted coordinates relative to mounted frames),
  or the items changed, and shows them as it places them; the few untouched cells the window leaves behind while
  scrolling stay shown (skipped by screen readers via `Core::set_left_behind`).
  Those in the render window, and those past the end of content that got shorter, also move out of the way: even a
  hidden view keeps a browser's scroll range as long as it reaches, and the list would stay scrolled past its rows.
  If a spare cell still shows a previously measured row, the list measures it with the bound rows before
  anchoring, resolving scroll commands and choosing the window.
  A row coming back into the window takes back the spare cell that still shows it (the window shrank and grew back
  as a panel showed and went), so it is not made again; spare cells follow their rows through splices. A row shows
  in one cell at most, so its elements exist once: a cell whose row went shows the row now at its old index, unless
  that row came there with its own cell; then the list (a component's or the runtime's) lets its content go before it
  reads there, and it is the first cell a new row takes. A TSX list's spare past the new end keeps its last row, unless
  that row is still in the list at another index (the browser's lists, which change by splice): then it goes too.
- **Hidden lists**: a list under `display: none`, on it or on any view above it, is not updated (`Core::update_list`
  returns at `Core::displays_none`): it keeps its window, its bound cells and its rows' sizes until it shows again.
  `displays_none` looks across layout roots, as a page of a navigation stack is one: tabs that keep their stacks
  mounted hide the stack, and its pages are laid out at the hidden stack's size of none. Updated there, a list would
  take that for its viewport and width, let its cells go and measure its rows at no width (a row as tall as a share
  of its width, a picture's, at none), and keep those sizes once the tab shows again. Hiding gives its cells and their
  views empty frames (`Core::emit_frames_in`, `Core::cull_frames_in` for a cell still waiting to be made) and marks
  each cell `relaid`, so the list emits its views' frames again as it places the cell on showing: a clean cell whose
  list kept its cross size (in a box of a fixed width) can skip layout, and its views would otherwise stay of no
  size.
- **Kept rows**: a row holding the keyboard focus, an open overlay (a row's menu or popover; not a hint) or an end of
  a text selection stays bound wherever the list scrolls, so the field keeps the focus and the menu stays open
  (`Core::sync_kept`, each commit before the lists update). Once none is left in it, the row is recycled as any other.
  The rows on either side of the focused row are kept with it: the platforms' Tab and Shift+Tab reach only views that
  exist, so the next row is always there for them, however far the render window lags behind (keys repeating faster
  than the reveal scrolls, a runtime list binding its overscan paced, the list scrolled away from the focus); the row
  the focus reaches scrolls into view, which renders the rows around it.
- **Revealing a view** (`reveal`, `ElementRef::reveal`): a command on the view that the
  core turns into `ScrollTo` commands of the `Scroll`s around it at the commit, in place among the commands
  (`Core::reveal_scrolls`, `core/measure.rs`), innermost first, each from where the ones inside it end up and the
  commit's earlier scroll commands put it (`Core::scrolled_to`) or, before that, where the last `ScrollTo` sent in an
  earlier commit goes until a report shows it applied (`ScrollState::target`, by the platforms' count of applied
  scrolls), along each scroll view's axis and clamped to the range the platforms scroll over (the zoomed content widened by
  `contentInset`: `-inset.leading ..= content * zoom + inset.trailing - viewport`); a scroll view already where it would go
  gets none, even at an offset outside that range (insets UIKit adds that the core does not know). `start` / `end` are
  physical along `horizontal` (left / right, RTL too). It walks the frames as `measure()` does: transforms and a `zoomTo`
  not reported yet are not taken into account. Lists are passed through (their offsets are their rows', `scrollToIndex`'s); platforms
  never see the command.
- **List scroll commands**: the core resolves a list's `scrollToEnd` / `scrollToIndex` to a `ScrollTo` with the sizes it
  knows, which are estimates for rows never rendered; the target stays pinned (`ListState::follow_pin`), and as the rows
  around it are measured the list follows it (a `ScrollBy`, or a retargeted `ScrollTo` while an animated scroll is in
  flight) until the rows in the viewport are all measured, the user scrolls away or the items change; an animated scroll
  that moves away from its target (farther than anchoring moved the target) once every scroll the core issued is applied
  was taken over by the user (a wheel, a drag, the scroll bar). On native desktops a vertical Home or End key reaches
  the core through `EngineControl::key_scrolled` before the native offset changes. A distant jump (more than three viewports) mounts
  its destination and scrolls there in one batch. A plain scroll's edge pin follows its measured extent, including
  a list in the scroll's viewport. An own list resolves the key in its usual command queue. Nearby moves animate
  when motion is enabled. On the web the browser moves first and the core follows the end of a non-inverted own
  list while its rows are measured. Relative keys release a pending document key.
- **Reading position** (`ListRef.measureScrollPosition()`, `ElementRef::measure_scroll_position`): answered by
  the core at the commit, as `measure()` is, from the list's own row positions (`ListState::scroll_position`,
  `Core::list_scroll_position`): the row the viewport starts in and how far into it, so an app keeps a reading
  position without adding up row sizes of its own, which would miss the rows the list measured but whose cells it
  recycled before placing them, and the estimates it uses for the rest. `scrollToIndex` with `viewOffset: -offset`
  restores it. Platforms never see the command.
- **Borders of a list** (`Core::list_border`): a list that scrolls itself computes its window, offsets, columns and
  scroll targets inside its borders, as a browser's scrollport is. The borders come in where it meets the platforms,
  which scroll it in its whole frame: its cells' frames start at the border's inner edge, and its content size holds
  the borders on both sides. A sticky range has no border in it, so a pinned cell stops at the border's inner edge.
- **Lists in their parent's viewport** (`viewport="parent"`, `ListLayout::viewport(ListViewport::Parent)`; `own`,
  the default, is a scroll view of its own): fixed when the list's native view is made (a change in the batch that
  makes it counts; later ones warn once). The list mounts as a plain view clipping its cells and lies in its parent's layout at its full length (padding,
  border and size limits as in a browser); its view is the nearest scroll view or own list around it on its axis,
  else the root view it is in. The window, `onLoadMore`, viewability and pins run unchanged in list coordinates.
  Anchoring is a browser's: the view moves only for rows measured or spliced wholly above its viewport's top while
  the list's start is scrolled past; `scrollToIndex`, `scrollToEnd` and `initialScrollIndex` scroll the view,
  clamped to its content. The scroll view's props (`onScroll` and the other scroll events, `scrollValue`,
  `refreshing`, `refreshIndicator`, `pullValue`, paging and snapping, `contentInset`, `scrollbar`, `scrollable`,
  `keyboardDismissMode`) and what needs a scroll view of the list's own (`inverted`,
  `maintainVisibleContentPosition`) are ignored there, each warned of once; a zoomable scroll view around it is not
  supported. Sticky rows stick to the view's viewport, as CSS `position: sticky` in its container. Its props carry
  `ViewProps::screen_order` (its axis): the platforms read its cells in the order they are on screen, as they read a
  scroll view's content, since recycled cells are not in their rows' order in the tree. Lists of their
  own pay nothing (`crates/nsh-core/src/core/parent_viewport.rs`).
- **List internals** (the window, binding cells, recycling): `crates/nsh-core/src/core/list.rs`; its rows under a
  layout animation (they slide though the core scrolls the list, a recycled cell appears in place): `core/list_motion.rs`
  (`docs/dev/animation.md` "Layout animation"). The render window is the viewport and one viewport of overscan on
  each side, at most 1000 pt (`MAX_OVERSCAN`), less for costly rows: each item cell counts its native views when it is
  laid out (`Core::views_in`), and `ListState::update_cost` spreads a budget of 512 views per side
  (`OVERSCAN_VIEWS`) over the shown rows' views per point, down to 200 pt (`MIN_OVERSCAN`). Rows of a few views keep
  the whole 1000 pt (a cap within an eighth of it is 1000 pt); a dense table's rows of dozens of views get about
  200 pt. A list in a row counts as one view: its cells are its own layout roots. The runtime's lists bind the overscan
  paced, nearest the viewport first, and the cells laid out meanwhile set the cap the rest binds within. A Rust
  component's list binds its first window's viewport alone and its overscan in the next round of the same commit, within
  the cap the viewport's rows set; the overscan's views are paced as any list's (`pace.rs`). So costly rows do not fill
  the full window with cells first. Lowering the cap later keeps the cells made for a wider window for recycling.
- **Paced binding** (the runtime's lists): what shows binds in the commit that assigns it (the viewport, sticky items,
  cells whose item moved); the rest of the overscan is bound by the engine over the following turns and frames
  within a budget. Cells assigned but not bound yet are moved out of sight like unassigned ones. Rust components'
  lists bind in the core, unpaced.
- **Rust components**: the same props are `Scrollable`'s methods (`scroll()`, `list(..)`) and
  `List`'s (header, footer, empty view, separators, sticky rows, viewability); `docs/dev/components.md`.
