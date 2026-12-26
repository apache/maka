# Native file drop

## Scope

Desktop views accept local files and directories dragged from another app, as
well as web links (`http:` / `https:`) dragged from a browser on AppKit, GTK
and Win32. AppKit, GTK, Win32 and the GPUI backend use the same events and
payload (the GPUI backend delivers local files only for now); Rust applications
need no JavaScript runtime. Ordinary pointer drags and title-bar dragging
retain their existing behavior. The application decides how to consume dropped
files and links.

iOS (`UIDropInteraction`) and Android (`View.DRAG_FLAG_GLOBAL` drags from
another app in split screen or a freeform window) deliver the same events. Their
drags carry no local paths until the drop, so `on_file_drag_enter` reports no
URLs there, and the drop copies each item into the app's temporary directory
and reports those copies' `file:` URLs. Neither platform delivers web links yet
(`links` is empty).

Both also deliver a drag of text (`EventKind::TextDrop`, Rust components only:
`RichEditor` inserts it where it was let go). A text input keeps the text drags
that reach it. Elsewhere the closest view around the drop that listens and is
enabled gets the text, and its HTML when the drag has some. On Android the
surface's drag listener (`FileDrops.java`) takes a text drag that no input took:
the drag of another app in split screen or a freeform window, or the app's own
selected text, which `TextView` drags when held. It reads only the text the drag
carries (an item's text, or its HTML as text), never a content URI.

The web backend hands over contents instead of paths, and also delivers web
links from `text/uri-list` when a drop carries no `Files`. A browser gives a
page only each item's kind and MIME type while a drag hovers (names, contents
and link URLs arrive at the drop, never as local paths), so its events carry
`EventPayload::FileContents`: file item types on entry (with `links` empty),
the read files in `files` or classified web links in `links` at the drop, and
`uris` empty.

## Contract

- `Interactive::on_file_drag_enter(listener)` receives
  `FileDragEvent { uris, mime_types, links }` for the active drop destination
  (unit listeners still work); `on_file_drag_leave(listener)` receives a unit
  event.
- `Interactive::on_file_drop(listener)` receives
  `FileDropEvent { uris, mime_types, page_position, files, links }`.
  `page_position` is where the files were let go, in the coordinates of a mouse
  event's `page_position` (the root view of the window, in points): a drop
  carries it as `EventPayload::FileDropAt` (or `FileContents` with a point);
  entry carries none. AppKit converts `draggingLocation` (window base
  coordinates) to the flipped event root as its mouse events do; Win32
  converts `IDropTarget::Drop`'s screen pixels with `ScreenToClient` and
  divides by the surface's scale; GTK, UIKit, Android and the browser use the
  drop point their pointer input uses. The GPUI backend sends no point yet.
- `mime_types` is derived from each URL's file name in `nsh-core`
  (`platform::file_mime_type`), when a payload is decoded for Rust or JS: the
  platforms send only URLs, no file is read, and every backend reports the
  same type for a name (`""` when the name says none, as `File.type`). On
  `EventPayload::FileContents`, `FileContents::mime_types` describes `files`
  only, and `nsh-core` prepends the name-derived types of `FileContents::uris`
  when decoding. `uris` stays `file:`-only, preserving spaces and escaped
  filenames. Native code converts the platform's local file list; the app can
  use its existing URL parser to obtain paths. AppKit resolves Finder's file
  reference URLs (`file:///.file/id=…`) to the path's URL
  (`file_drop::local_file_uri`), for drops, pastes and `Clipboard.readFiles`
  alike.
- Web links (`http:` and `https:`) travel in `links` (always present, empty
  when none). Every backend classifies candidate URLs through
  `nsh_core::platform::web_link(&str) -> Option<String>`, which accepts only
  absolute `http:` / `https:` URLs with a non-empty host (at most
  `open_url::MAX_URL_LEN` bytes) and returns the normalized URL; other schemes
  (`javascript:`, `data:`, `ftp:`, `file:` as a link) and relative URLs are
  dropped silently. Plain text that looks like a URL is not a link: backends
  read only URL drag flavours (AppKit `public.url`, Win32
  `UniformResourceLocatorW` / `UniformResourceLocator`, GTK `GdkFileList` /
  `text/x-moz-url`, Web `text/uri-list`), never plain-text flavours.
- Payload choice and per-item rule: local-file-only drags keep their existing
  payloads (`EventPayload::FileDrop` / `EventPayload::FileDropAt`, or
  `EventPayload::FileContents` for contents/promises). Any drag carrying links
  sends `EventPayload::FileContents` on both entry and drop, carrying local
  `uris` (if any), any `files` (and their `mime_types`), `links`, and
  `page_position` on drop (`None` on entry). When one dragged item offers
  several representations, it arrives as a file only: local file URL >
  promised file > inline image data > web link; across separate items, each
  item arrives in its own field in the drag's order. (GTK takes no picture data
  or file promises and Win32 takes inline image data and local `file:` URLs from
  `UniformResourceLocatorW`/`A` but not `FILEDESCRIPTOR`/`FILECONTENTS`, so a
  browser image offered only as file contents arrives as its link there; on Web
  and Win32, the URL flavour carries no per-item association with files, so a
  drag carrying files delivers files only.) A drag offering only web links is
  accepted by a destination listening to `on_file_drop` (Copy operation), and
  `on_file_drag_enter` reports its `links` (on the Web, browsers hide drag
  data until drop, so entry leaves `links` empty and a `text/uri-list` drop
  with no acceptable link emits `on_file_drag_leave` instead of `on_file_drop`).
  A drag with neither acceptable files nor acceptable links remains refused.
- The native destination is the closest eligible ancestor of the hit view.
  It must listen to FileDrop and be enabled. Native modal roots bound the search.
  Native code answers drag acceptance synchronously from mounted state; it
  never waits for a Rust or JS callback.
- Text inputs are part of the destination around them. AppKit offers a drag
  to the deepest view registered for one of its types, and a text view (a
  text area, the field editor of a focused field) registers for files to
  insert their paths: their drag callbacks (`text_input.rs`) send a drag of
  files or web links to the destination hit testing finds (`file_drop::text_*`),
  and leave text drags, and files or links over an input outside any
  destination, to the text view. GTK's text widgets accept strings only and
  the root's capture-phase controller takes the drop first; Win32 and GPUI
  draw their own editors, so hit testing alone routes the drop there.
- Moving between targets emits leave/enter. Leaving the window, cancelling or
  completing the drop clears the active target. Removal/disablement rejects a
  subsequent drop and releases destination state.
- On the GPUI backend the first enter comes with the platform's first move
  report after the drag enters the window, not with the entry itself: the
  layer that receives the drag appears with the drag's next frame.
- The operation is Copy. AppKit also takes the generic operation when the
  source offers no copy, as chat apps and similar sources do when they drag
  a picture as image data; such pictures, and promised files, drop as their
  contents (`files`; see "File drag metadata" in `macos.md`). A Move or Link
  drag operation is refused. Delivery means the user dropped the URI list, not
  that the application accepted or read the files. No transfer starts
  automatically.

## Implementation sequence

1. Add appended event kinds, a typed payload and Rust callbacks. Keep JS
   declaration/payload conversion and Android event numbering synchronized.
   Verify typed delivery, wrong payload rejection and disabled listeners.
2. Add native destination handling in AppKit, GTK and Win32. Reuse each
   platform's hit testing and modal boundaries; keep file lists off pointer
   move paths. Verify nested targets and target removal.
3. Add Rust/TS examples and matching English/Chinese documentation. Run core,
   engine and workspace checks plus native builds and runtime drag exercises.
   Compare counter trace item counts before/after.
4. Open an upstream PR with every public API and exhaustive-match break listed.
   Omasend continues to use upstream main until this capability is merged.

## Acceptance

Drop one file, several files, directories and filenames containing spaces and
non-ASCII characters. Verify disabled targets, nested targets, modal isolation,
window exit/re-entry and cancellation. Verify that Rust callbacks receive the
same URI list as JS callbacks. AppKit, GTK and Win32 runtime evidence is required
before claiming cross-platform completion; off-platform empty-crate builds do
not count as native validation.

## Current evidence

The shared core and JS protocol tests pass (393 tests); the AppKit crate passes
46 unit tests and two doctests with JavaScript disabled, including local URL
filtering and first/last destination registration. AppKit compilation and strict
Clippy pass. The AppKit destination callbacks are implemented, but a real Finder
drag and native target switching have not been exercised. GTK destination
handling now uses a typed GdkFileList controller, the existing hit testing and
first/last-listener registration. It has not been compiled or exercised on Linux;
no additional tests were run at the user's request. Win32 now implements an OLE
IDropTarget with CF_HDROP delivery, screen-to-client coordinates, modal-bounded
hit testing and destination revocation. It has not been compiled or exercised
on Windows. The Rust gallery includes a file-drop destination, and matching
English/Chinese View reference pages show Rust and TSX callbacks. The new example
has not been compiled or exercised. Complete workspace/platform checks, native
drag exercises and trace comparison remain outstanding. This branch is not ready to merge or consume in Omasend.

The GPUI backend passes its unit tests, including a simulated drag that moves
between nested destinations, leaves the window and drops where nothing listens.
A real Finder drag into a GPUI application was exercised on macOS; real drags
into the GPUI backend on Linux and Windows have not been exercised.
