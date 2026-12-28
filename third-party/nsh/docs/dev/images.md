# Images

- **Images**: background NSURLSession / file read → ImageIO downsampling decode at the view's pixel size → `NSCache` (purged under memory pressure);
  requests for the same key are coalesced and downloads nobody waits for are cancelled (Android: HttpURLConnection / APK assets →
  `BitmapFactory` sampling, same coalescing; a cancelled download's connection is closed, as an interrupt does not wake a thread waiting on a socket;
  `BitmapFactory` ignores a photo's EXIF orientation, so `Images.decode` turns the bitmap upright and `getSize` measures it so; downloads and file and asset reads run on threads of their own
  apart from decodes, so a stalled download never holds a decode, an in-memory `data:` icon's included). With `cover`, iOS and Android decode large enough to fill
  both of the view's sides (iOS with `fill` too, `image::fills`), so an image of another shape than the view decodes past the view's longer side. On Android `fill`
  does too, and a bitmap goes from its power-of-two sample to the exact size its view needs (`CoverDecode.size`) when that
  saves 256 KiB or more. An image that does not fill its view keeps its sample's size inside a scroll view that zooms in,
  where the pixels past the view's show (`CoverDecode.SAMPLED`). An image whose
  view is laid out larger than it was decoded for (a thumbnail that opens, a Markdown image whose box grows once its size
  is known) decodes again (iOS `Mounter::queue_sharper_image`, Android `Mounter.sharpenImage`): the one shown stays until
  then, and the app gets no load events for it. On Android an animated image is a new drawable and plays from its first
  frame again, and one the decoder's budgets keep smaller than asked for (a long SVG) is not asked for again. Its
  decode threads have a stack of 8 MB (`Images.DECODE_STACK`), for an SVG as deeply nested as `nsh_core::svg` reads. Android's
  reusable bitmaps are entries of the process
  image budget, charged at `Bitmap.getAllocationByteCount()`. A view, cross-fade, video poster or canvas holds
  its entry until it replaces or releases the image. Android memory pressure clears idle entries, prefetched bytes,
  baked shadows and menu icons (`Caches.java`). A file's bitmaps are kept under its size, inode and modification time as
  well (`Images.stamp`): a view that finds one shows it at once, a decode thread then looks at the file, and one written
  again since replaces the picture without a fade or load events (`Mounter.imageChanged`). A file just decoded is looked at
  once more, for one written while it was read. A view already showing a file
  does not follow it, and a canvas, a placeholder or a notification that got the old picture keeps it; the next one gets
  the new. Run the ARM64 device regression with
  `python3 crates/nsh-platform-android/tests/image-budget/run.py` (Android SDK 35, NDK, JDK 17 and the
  `aarch64-linux-android` Rust target; `ANDROID_SERIAL` selects a device). During development `asset:/path` goes through the dev
  server's `/assets/`; `nsh build` copies assets to `out/assets/`, `nsh package` puts them in the app. Cache keys include the decode
  size and the blur radius. `blurRadius` is a stack blur on the decoding thread (`blur.rs`, `Blur.java`: the same algorithm, in
  pixels). `placeholder` loads after the image request and shows until the image arrives; the image then fades in over
  `fadeDuration` (iOS: `CATransition`; Android: alpha over the placeholder; default 0 on iOS and 300ms on Android, as in React
  Native). Android's `ImageBox` normally releases the placeholder bitmap and its shader on the last draw of
  a fade. A covered page or a background window can miss that draw. If the view becomes hidden during a fade,
  or its source arrives while hidden, a one-shot callback releases the placeholder at the same deadline. The
  view starts hidden until Android reports it visible, since a child added under a covered page may get
  no initial callback. The source keeps its lease so a back gesture can draw it immediately, even offline.
  Animated images: iOS decodes up to 600 frames into an animated `UIImage` (frames repeated by their delays' common
  divisor) played by a discrete `CAKeyframeAnimation` on `contents` (a tinted animated image shows its first frame).
  On macOS the keyframe animation uses ImageIO's total play count for GIF and WebP. For finite playback the model layer
  holds the last frame so removing the animation leaves it visible. Android
  (API 28+) uses `ImageDecoder` → `AnimatedImageDrawable`, not cached (each view plays its own copy; no blur); a GIF below
  API 30 (from API 26) plays from a `Movie` of its own (see the pitfall in `pitfalls.md`). Out of sight (its parent not
  shown or wholly off screen) an Android animated image pauses at the frame it reached when it asks for the next, and
  plays on from it once it comes into sight (`ImageBox.invalidateDrawable`, `Mounter.heldImages`): hwui draws a window
  frame for any view invalidated, seen or not. Windows, Linux and GPUI decode
  GIF and WebP with `nsh_core::image::animation` at the view's size bucket: frames over 48 MiB stream on Windows and
  Linux (the encoded file kept, a worker decoding two frames ahead of the one showing while the view is drawn, streams
  sharing 128 MiB of working memory, four at once), so an enlarged screen recording keeps its detail; GPUI, which draws
  an animation as one image of every frame, and an animation too large to stream decode as small as the frames fit. `onLoad` reports the
  source's size in pixels on both platforms, whatever size the view decodes at. On iOS and macOS only the formats that
  animate (GIF, APNG, WebP, HEIF and AVIF sequences, JPEG XL) play their images as frames; a still file of several
  images shows one, the icon size that fits for ICO, ICNS and CUR and the primary image otherwise (a TIFF's first
  page), and `onLoad` reports that image's size (`nsh_platform_apple::image_source`). Downloads are shared per URI (also between
  views decoding at different sizes) and report `onProgress` at most every 100ms; `Image.getSize` / `Image.prefetch` (Rust,
  `nsh_core::runtime`) ask with `Command::ImageInfo`, are answered by the root's `ImageInfo` event (which the core
  resolves, never JS) and keep the downloaded bytes in a data cache (32 MB) until a view
  decodes them; the terminal answers them as Linux does (`nsh-platform-tui` `image.rs`, `docs/dev/tui.md`). Android `ImageBox` draws its borders above the
  image (as Core Animation's layer border).
- **Loading and memory** (`nsh_core::image`, the design in `image-loading-design.md`; Linux, Windows, macOS, the terminal and
  GPUI: iOS and Android keep their own loaders, above). One loader per process (`image::loader`) reads every view's, canvas's, `getSize` / `prefetch`'s and `element::svg`'s bytes: a
  `Location` (`http(s)`, a file, `asset:/` by the surface's `AssetBase` — the dev server, a directory, or
  `Directories` looked in in order — or the engine's `Assets` reader, bytes in memory) named by one source key (`Location::key`; a file outside `AssetBase` stamps its cache key with its size and modification time, and its cache entries stay bound to that key until a dedicated `nsh-image-stat` check thread — separate from the download slots — finds a new size or mtime, retires the old L3/L4 entries, and swaps in the reloaded picture. Nothing watches files: a file is looked at when a view mounts or loads its picture. A picture whose bytes are in L3 but not decoded at the size asked for goes through that thread too, not a download slot. Already-mounted views keep their picture until mounted or reloaded again, one-shot loads — canvas bitmaps, menu/tray/notification icons, and placeholders — and uncached macOS filtered variants answer with the cached file while scheduling a passive metadata check so a change made just before the load is picked up on the next load, iOS and Android keep their own native loaders and do not get this check, and an in-place rewrite with the exact same byte size and modification time is not detected); one read per key in flight, later requests waiting on it; reads
  and downloads on their own threads apart from decodes, both highest `Priority` first (`Visible`, `Normal`, `Prefetch`; `Ticket::set_priority` moves
  a waiting one); the download itself is a `Transport` (`Context::transport`, else the process's
  `set_transport`, else ureq with feature `loader`): macOS sets an `NSURLSession` one and builds without ureq (the system's proxies,
  authentication and App Transport Security), Linux, Windows and GPUI use ureq, and the loader checks the size limit
  and cancellation again on what a transport returns; a bounded read queue; a `Ticket`
  dropped by its last waiter cancels the read in its queue or between two chunks of its download. Limits:
  `MAX_BYTES` (64 MiB) a response or file, `TIMEOUT` (60 s) a request, `MAX_REDIRECTS` (20) redirects, each checked
  by `Access::media_redirect` and never from `https` to `http`. A failed read is answered from memory for
  `FAILURE_TTL` (30 s). L3: the encoded bytes of the last reads (`ENCODED_BYTES`, 32 MiB on the desktops and 16 MiB on the phones, or the app's own with `loader().set_encoded_limit`), so a decode at another size, an SVG parsed again or `getSize` reads nothing again.
  Decoded images (L4, `Images<V>`: the backend gives it its decoder, bytes to its picture at a `Target`) are decoded
  at the size their view shows them: `Want` (the box in points, the device scale, the resize mode; an empty box: the
  natural size; one side alone scales by that side) gives the longest side the fitted image needs in pixels, rounded
  up to a size bucket (`image::bucket`), so views of similar sizes share an entry. The natural size comes from the
  bytes' header (`Natural::of`, `imagesize`; an SVG's `svg::size`) before the decode, and is retained while at least
  one decoded entry for the source remains. Eviction of its last bucket releases the metadata too; active images
  keep it through their leases. A cached request is answered from memory, here and now. Entries are keyed by (source key, bucket,
  `Frames`), one decode per key at a time. Every entry, the SVG drawings of `element::svg` included, counts in one
  `Budget` per process (`image::budget()`, `default_budget()`: on desktops a sixteenth of the memory, at most
  256 MiB; on phones an eighth, at most 128 MiB) with what it costs: its pixels, its GPU copies (`MemoryCache::add_cost`) and each variant (a smaller
  decode, a baked effect) as an entry of its own. A view holds a `Lease` on what it shows: leased entries are never
  evicted; the others go oldest first, across all the budget's caches, whenever it is over its limit (so images that
  scrolled away go before anything on screen), and an entry larger than the whole budget goes with its last lease.
  L5: a backend's GPU copy lives as long as its entry (`MemoryCache::with_on_evict` for one that must release it
  itself; GDK drops a texture's GSK upload with the texture). Linux (`nsh-platform-linux` `image.rs`): a view starts
  its loads once it has a frame (a new one's comes after its source, so they start at `HIGH_IDLE`, before the next
  frame is drawn), with the `Want` of its frame and the surface's scale; a bitmap that shrinks decodes with the
  `image` crate and `thumbnail` (shrunk as decoded, before it takes 4 bytes a pixel), others with GDK's loaders; an
  entry costs its pixels twice (the texture and its GSK upload); a frame that grows past the bucket shown loads the
  next one and swaps it in without load events; dropping the view drops its loads and leases. Windows
  (`nsh-platform-windows` `image.rs`; type-checked, not run): the same, posting back to the UI thread
  that asked with `UiThread::invoke`; WIC decodes and its scaler (Fant) shrinks to the bucket (known opaque formats scale
  directly before 32bppPBGRA conversion so codecs such as JPEG can downscale natively; alpha and indexed formats convert
  to premultiplied 32bppPBGRA first), the `image` crate for animations and what
  WIC cannot read; a `Frame` keeps its premultiplied BGRA pixels and makes its Direct2D bitmap when first drawn,
  which then adds its bytes to the entry (`add_cost`, once: one made again after a device loss or `gfx::trim` replaces it);
  `gfx::trim` drops cached bitmaps while every window on the thread is hidden and they are recreated lazily on redraw;
  evicting the entry releases its bitmaps (`on_evict`). macOS (`nsh-platform-macos` `image.rs`): ImageIO thumbnails
  (`CGImageSourceCreateThumbnailAtIndex`, `ThumbnailMaxPixelSize` the bucket's side when it shrinks; an upright image
  at its own size draws straight into its surface, with no thumbnail in between) and the bucket's SVG raster; each
  frame of an 8-bit sRGB / Display P3 image, still or animated (and SVG / transparent RGBA decodes), is backed by a
  single non-volatile `'BGRA'` `IOSurface` handed directly to Core Animation (tagged with `kIOSurfaceColorSpace`),
  reserving one page-rounded store instead of two, for at most `MAX_SURFACES` (12,000) frames at once: macOS gives a
  process 16,384 surfaces, and one-page frames would take nearly all of them as they fill the budget; frames past it,
  HDR / >8-bit, non-sRGB/P3, zero-copy opaque RGBA, and
  filtered pictures keep `CGImage` backing and reserve two page-rounded stores per frame (decoded pixels plus Core
  Animation's display copy, a conservative estimate, not a process footprint cap); a tint mask shows the same surface;
  secondary consumers (filters, canvas, menu icons) materialize a `CGImage` on demand;
  a blur and the view's color matrix are baked into a variant (an entry of its own in the same budget, keyed by the decoded entry
  and the look) on a GCD queue; a view starts once its decoration sees a size and loads a larger bucket when it
  grows or its window moves to a denser screen;
  it downloads through `UrlSession` (the shared `NSURLSession`, a task delegate per download handing the
  response and data to the loader thread, which cancels the task when its ticket is dropped, past `TIMEOUT` or past
  `MAX_BYTES`; every redirect checked by `loader::redirect`, at most `MAX_REDIRECTS`). GPUI (`nsh-platform-gpui` `image.rs`): the decoded `RenderImage` and, on the main thread, its picture
  (`PICTURES`, dropped when the entry is evicted, so its textures leave the atlases once no view shows them); the
  atlas copy (once drawn) and each variant (its pixels and their atlas copy, given back when trimmed) count in the
  entry through `add_cost`. Allocators retain freed heap pages (glibc in resident memory; Apple's
  libmalloc in magazine and large-cache pages counted in `phys_footprint`), so the budget has the
  allocator give memory back (`malloc_trim(0)` on glibc, `malloc_zone_pressure_relief(NULL, 0)` on
  Apple targets) after `Budget::clear` and after every 64 MiB evicted. Measured with
  `heap_while_scrolling_remote_photos` (ignored; `cargo test -p nsh-platform-linux heap_while -- --ignored
  --nocapture`): 1,000 4000×3000 JPEGs (4.8 MB each) from a local server, 200×150-point thumbnails at 2×, a row every
  100 ms (`NSH_IMAGE_ROWS` rows on screen, `NSH_IMAGE_BUDGET_MIB` the budget). With the default budget (256 MiB
  on this 16+ GiB machine, full at 255 MiB counted): 8 rows on screen, 321 MiB resident at the end and 350 at the
  peak, 163 after `Budget::clear` (10 MiB left in the budget); 32 rows, 320 / 371 MiB, 194 after the clear (46 MiB
  left). With 512 MiB (the first default): 8 rows, 449 / 475 MiB, 190 after the clear; 32 rows, 452 / 485, 210. The
  old loader's full-size textures: 430 / 482 MiB with 8 rows (732 MiB counted for the 8 on screen), 1,254 / 1,306
  with 32. Without giving memory back, the resident size stayed near its peak after the clear (448 MiB).
- **Fit and position**: the `objectFit` style (CSS's `object-fit`: `fill`, `contain`, `cover`, `none`, `scale-down`;
  the `object-*` fit classes set it, and the style wins over them as in CSS; `Style::pending`, a node's `object_fit`;
  images cover their box by default, videos are contained; Rust's `.object_fit(..)` sets the same style) sizes
  the image and the `objectPosition` style (`ObjectPosition`, CSS's `object-position`, parsed by
  `css::object_position`; `object-top`, ... set it) places it, both computed by one function, `ResizeMode::fit`
  (`Center` keeps the natural size, CSS's `none`, and `ScaleDown` shrinks what is larger than the box, CSS's
  `scale-down`, on every platform). Natural size here is in points: the source's declared `ImageSource::size`,
  an SVG's intrinsic points, or a bitmap's source pixels over its file-name density (`@2x` is half), not the
  decoded raster's pixels over the screen scale (iOS `DecodedImage::natural_points`, macOS `image::natural`).
  iOS and Android decode a `Center` image at its own size, not its view's. The
  position is the image's, not the view's: it travels in `ImageOptions::position` with `MountItem::Image`, and a change
  sends that item again, not a `ViewStyle`. So does `imageRendering` (`ImageRendering`, `ImageOptions::rendering`:
  `pixelated` magnifies with nearest-neighbor sampling: Core Animation's `kCAFilterNearest`, Direct2D's
  `NEAREST_NEIGHBOR`, GSK's `Nearest`, Android's unfiltered bitmap paint, CSS's `image-rendering`; shrinking still
  smooths, as CSS's). iOS and macOS show the image in a picture layer inside the clipped image
  layer, framed at the fitted rectangle (the tint and its mask inside it); Android translates its draw matrix by the
  position; Windows, Linux and GPUI draw at the fitted rectangle; the web sets CSS's `object-position` on the `<img>`
  (and the tint mask's position).
- **Natural size on Android** (`ImageFit.naturalPoints`), for `none` and `scale-down`: in points, the size the source declares
  (`ImageSource::size`), an SVG's own, or the source's pixels before it was decoded smaller over the density in its file name; never
  over the screen's. The image and its placeholder each carry their own (`Mounter`'s `IMAGE`).
- **Disk cache** (`nsh_core::image::DiskCache`, `image/cache.rs`): the encoded bytes of every `http(s)://` image (views,
  canvases, `getSize` / `prefetch`) are kept on disk on every native backend, so an app reopened shows what it showed
  without a download, and offline. One implementation in the core; each loader keeps its own networking and routes a
  download through it: `lookup` (a fresh copy, or a stale one's validators) before the request, `complete` after it
  (desktops: the core loader's `DiskCache::load` around its transport's downloads, ureq or macOS's `NSURLSession`
  with `ReloadIgnoringLocalCacheData` so the shared `URLCache` never answers for it; iOS: the lookup on a GCD queue and
  `complete` in the `NSURLSession` delegate, with an `NSMutableURLRequest` carrying `If-None-Match` /
  `If-Modified-Since` and `ReloadIgnoringLocalCacheData`, so the shared `URLCache` never answers for it; iOS starts the task from the main thread (`LoadEvent::Download`) so cancelling still works;
  Android: `Native.imageCacheLookup` / `imageCacheComplete` around `HttpURLConnection` on the image threads, the
  body crossing JNI only to be stored). Policy (RFC 9111 for a private cache, simplified): `200` / `203` are stored
  unless `no-store`, `Vary: *` or over an eighth of the cache; fresh for `max-age`, else `Expires` − `Date`, else a
  tenth of the time since `Last-Modified` (at most 7 days), less the response's age; stale at once with `no-cache`
  or no freshness. Stale copies are revalidated (`304` refreshes them by its headers over the stored ones, `4xx`
  drops them) and served when the request fails or the server answers `5xx`, unless `must-revalidate` / `no-cache`.
  A download that ends at a redirect it did not follow drops the entry and serves nothing; one the app may not load
  arrives as `Fetched::refused` from the core loader's ureq and macOS's `NSURLSession`, and as the unfollowed `3xx`
  from iOS and Android.
  An entry keeps the redirects its download followed (`Fetched::redirects`, reported by every loader: the core
  loader's ureq, macOS's and iOS's `NSURLSession` delegates, Android's `Images.java` through `imageCacheComplete`).
  `lookup`, `complete` and `load` take the app's `Access` and check those redirects with `Access::media_redirect`
  before a copy is served, fresh or stale: what an app may load can narrow after a copy was stored (its capabilities,
  the embedding app's grant), and a fresh copy is served without a request that would check it. An entry one of them is
  refused for is dropped and is a miss, so the request that follows fails as a first one would. A `304` serves the
  copy on disk only after the same check, and its request's redirects replace the stored ones. A copy whose redirects
  cannot be kept whole (a control character in one, a header over `MAX_HEADER`) is not stored. The check is the disk
  cache's: it runs when a load reaches the disk (`lookup` / `complete`), and covers a copy kept from an earlier run.
  What the process already holds in memory is keyed by URL and served before the disk is asked: the loader's encoded
  bytes and remembered failures (`loader.rs`), the decoded images, Android's `Images.java` caches.
  Keyed by URL alone (sources carry no request headers, so `Vary` other than `*` cannot differ). `asset:/` URIs are
  never kept (the dev server's change with the app). Each entry is one file named by a digest of its URL (URL,
  redirects, policy headers, body, CRC32 of them; format `NSHIMG2`: entries of `NSHIMG1`, which kept no redirects, are
  an unknown format, never served, deleted when their URL is asked for again and otherwise trimmed with the least
  recently used; a runtime of either format deletes the other's entries on a directory they share), written under a
  temporary name and renamed: readers on any thread, surface or process see a whole entry or none, without locks; one
  that does not read back whole is deleted and is a miss. LRU
  by modification time (a hit refreshes it at most every 10 minutes); past its limit a scan deletes the oldest down
  to three quarters, and drops temporary files over an hour old. Every engine opens its handle in
  `<root>/<app id>/images` from `EngineConfig::cache` (`CacheOptions::images`, 256 MiB by default:
  `DEFAULT_DISK_CACHE_SIZE`), hands it to the platform (`Engine::image_cache`) and gives the core the same one for
  `element::svg` (`Core::set_image_context`); handles opened on one directory with one bound in a process are one
  cache (`DiskCache::open`), so its size is counted once, and the files are what processes share.
  Where the root is and how embedders set it: `embedding.md` "Caches". Development hosts given `--data-dir`
  (`nsh test --target`) keep the caches in it (`CacheLocation::Dir`), so a test starts cold. The web runtime leaves
  caching to the browser's HTTP cache.
- **In-memory images** (`nsh_core::image`): `data:` URIs and `blob:` URLs are resolved once, in shared code, and their
  bytes travel with the source (`ImageSource::data`, an `ImageData`: shared, cloned without a copy, equal by
  identity). The core decodes a `data:` source (base64 or percent-encoded) when the prop is set
  (`ImageSource::inline`, in `set_prop`, for TSX and Rust components alike), never per load. A `blob:` URL's blob
  lives in the JS VM (`nsh-js` `web/blob.rs`): `dom.rs` hands the decoded prop to `blob::resolve_image_source`, which
  gives the source the blob's bytes (`Blob` keeps them in an `Arc<[u8]>`, so no copy and no base64 in JS); a URL
  revoked or never made keeps its `blob:` URI and no bytes, and the platform reports `onError`. Revoking a URL later
  changes nothing: the source holds the bytes. Either way the source then goes by `data:<type>;nsh-key=<digest>`
  (`ImageSource::with_bytes`; SHA-256, 128 bits, hex), so cache keys and coalescing hash a few dozen bytes, the
  shadow tree keeps no base64 text, equal bytes share one decode whatever URL named them, and no app can make a
  key another surface's image uses (the caches are per process). The access check lets `data:` and `blob:` through
  (bytes the app has); only `Image`'s `src` and `placeholder` and Rust components' image props (an `ImageSrc`,
  whose decoding asks `JsHost::image_blob`, which `nsh-js` answers with the same `blob::resolve_image_url`, so an
  `Avatar`'s `src` and an `<Image>`'s of one URL share their key and bytes) resolve a `blob:` URL to an image, a
  native `<Video>` to a file (below), and a canvas image given one reports the platform's error. `Image.getSize` of a
  `blob:` URL reads the size from its bytes' header in the core (`runtime/image.rs`, `picker::image_size`), with no platform request, so it answers in headless
  runs too; `prefetch` of one resolves at once. A `data:` URI that does not decode becomes `data:,`
  (shows nothing, `onError`): an app writing a key itself never reaches another surface's cache entry. A `blob:`
  URL keeps the key and bytes it resolved to (`BlobUrls`), so setting it again hashes nothing and sends nothing new.
  iOS, macOS, Windows, Linux and GPUI decode `ImageSource::data` as they do a download's
  bytes (`Location::Memory`, served without the download map or the `getSize` data cache; iOS wraps the bytes in an
  `NSData` without a copy); the backends that get only a URI look the bytes up by it in an `InlineImages` (weak
  references: an entry lives while a source holds the bytes): Android's `Images.java` reads `data:` / `blob:` URIs
  through `Native.imageBytes`, the web runtime gets them once per key (`image_bytes`) as a browser blob URL that
  `asset()` maps the key to, revoked (`release_image`) when no source holds them. `Image.getSize` / `prefetch` of a
  `data:` URI decode it on the platform (`nsh_core::image::decode_data_uri`, the one decoder every backend uses).
- **Videos from memory** (`core/video_source.rs`, `core/temp_media.rs`; not on the web): players open neither a
  `blob:` URL nor a `data:` URI, so the core writes the bytes to a temporary file on a blocking thread and mounts its
  plain path. `nsh-js` gives a `<Video>`'s `blob:` URL the blob's bytes when the prop is set, so revoking it later
  changes nothing; the core decodes a `data:` URI on the same thread. The video has no source until the file is
  written, and the last `seek` asked meanwhile follows the source. The file goes with the source, the node or the
  core. Files are in `<app cache>/media/` (else the system's temporary folder), one locked directory per core; the
  next start removes those of processes that died, and nothing the app keeps in that folder. A malformed URI or a
  failed write is the video's `onError`. `AudioPlayer`s use the same files (`core/audio_source.rs`, `audio-design.md`).
- **Pixel buffers** (`ImageSrc::rgba`, Rust only): an `ImageData` made by `ImageData::from_rgba` keeps the app's
  straight RGBA buffer (no copy) and reports it through `ImageData::rgba()`. The source goes by a fresh
  `data:image/png;nsh-key=<random>` key per buffer (no digest of megabytes of pixels per frame; the key's form is one
  `ImageSource::inline` turns into `data:,` when an app writes it, as for digests), and its natural size is the
  buffer's (`Images::decode` reads it from `rgba()`, not a header). `ImageSrc::size(Size<Points>)` declares the
  natural layout size of `image()` independently: a 200×100 buffer drawn at 2× can lay out at 100×50 points.
  Without it, `rgba` lays out at its pixel width and height in points. The builder sets the source's existing
  size metadata, as `ImageAsset::size` does; the key, pixel data and reported pixel dimensions stay the same.
  Windows, macOS, Linux and GPUI take the pixels in their decoder closures (`from_rgba`: no decode or
  downsampling). macOS scans the alpha bytes: fully opaque buffers become sRGB `NoneSkipLast` CGImages over a
  data provider holding the original `ImageData`, with no pixel copy or premultiplication; the provider releases
  its source when its last image reference goes away (reserving backing storage plus a display copy). Buffers with
  transparency premultiply directly into an sRGB `'BGRA'` `IOSurface` (reserving a single page-rounded store, falling
  back to bitmap storage if surface allocation fails).
  iOS makes its images the same way (`nsh_platform_apple::rgba`), at the buffer's own size. Android copies the
  pixels into its bitmap, premultiplied, with no decode (`Native.pixels`), and keeps that bitmap cached like any
  image's until the buffer's last source goes, so a view shown again finds it. The browser's `<img>` shows files
  only: it gets a PNG made when the source is handed over and not kept. The other backends copy into their own
  format. `ImageData::bytes()` still encodes a PNG for a caller that asks for one. Old frames leave the caches as
  any unshown source does.
- **Picked images** (`nsh`'s `Picker`, `nsh_core::picker`): `Picker.pickImages` sends the root `Command::PickImages` with a
  `PickRequest` checked in Rust (`limit`: 1 for a single pick, at most `MAX_PICKED` = 100; `max_dimension`, `quality`
  as a `Percentage`, `PickFormat::Compatible` / `Current`); the `picker` capability gates it (denied: `[]` and a log
  line). What each image becomes is decided by `PickRequest::needs_encoding` from its type and its size with its
  orientation applied: JPEG, PNG, GIF and WebP stay as they are; another format (HEIC, HEIF, TIFF) becomes a JPEG
  unless `Current`; an image whose longer side passes `max_dimension` is decoded upright, scaled to fit
  (`scaled_size`) and encoded again, a PNG as a PNG and anything else as a JPEG of `jpeg_quality()` (0.9 by default);
  a `quality` re-encodes JPEGs too. Re-encoded images carry no metadata (no EXIF location); kept ones keep theirs.
  iOS: `PHPickerViewController` (PhotosUI loaded with `dlopen`, as WebKit is; no photo library permission), its
  `preferredAssetRepresentationMode` compatible (the system turns HEIC into JPEG) or current, ordered selection when
  several; each item's file is read inside `loadFileRepresentationForTypeIdentifier`'s completion (the file goes when it
  returns) and prepared with ImageIO (`picker.rs`: `CGImageSourceCreateThumbnailAtIndex` with the transform and the
  longer side, `CGImageDestination` with `kCGImageDestinationLossyCompressionQuality`). macOS: an `NSOpenPanel`, a
  sheet of the window while the user sees it, else a window of its own (`window::panel_window`, `macos.md`), and the
  same ImageIO preparation (`nsh-platform-macos` `picker.rs`, tested with `sips`' HEIC). Android
  (`Picker.java`): `MediaStore.ACTION_PICK_IMAGES` (API 33+, or 30+ with SDK extension 2), else `ACTION_GET_CONTENT`
  for `image/*`, started by a headless retained `android.app.Fragment` added to the view's activity (the embedding app
  forwards no result); the bytes are read from the content resolver, sized with `BitmapFactory` bounds and the EXIF
  orientation, and re-encoded with `BitmapFactory` (power-of-two sampling), an orientation `Matrix` and
  `Bitmap.compress`; `Native.picked` hands them over. Web: an `<input type=file>` (`cancel` answers empty), scaled
  with `createImageBitmap` (`imageOrientation: "from-image"`) and an `OffscreenCanvas`; `nsh_picked_file` /
  `nsh_picked` hand the bytes over. Windows: `IFileOpenDialog` on a thread of its own, and WIC preparation through
  `nsh_core::picker::prepare_image` (`picker.rs`: EXIF orientation with rotated sources cached before flipping,
  scaling with `IWICBitmapScaler` before rotation, PNG and `ImageQuality` JPEG encoding, alpha composited over white
  for JPEG, preserving RGB ICC color profiles, with an `image`-crate fallback for GIF logical canvases and WebP when
  no WIC codec is installed). Linux (`gtk::FileDialog`) and GPUI (`prompt_for_paths`)
  read the files as they are (`nsh_core::picker::read_files`), offering only the formats `dialog_extensions` lists for
  the request (with `Compatible`: the four that stay as they are); they scale nothing.
  Every backend answers once with the root `Pick` event, `EventPayload::Picked { id, files }`, the bytes in
  `ImageData` (no base64 anywhere); the core cuts the list to the limit and fills in sizes, types and file extensions
  from the bytes (`PickedFile::fill_in`, `imagesize`), and `nsh-js` makes each a `File` over a `Blob` sharing those
  bytes, so `URL.createObjectURL(file)` shows it in an `Image` and `fetch` / `FormData` upload it without a copy in JS.
  An embedder's `PickerBackend` (`EngineConfig::picker`) answers in place of the platform: no command is sent.
- **Picked files** (`Picker.pickFiles`, `nsh_core::picker::FilePickRequest`): `Command::PickFiles` with a limit and the
  `file_dialog::FileFilter`s offered, gated by the same `picker` capability and answered by the same `Pick` event. The
  desktops reuse the open dialog of `file_dialog` (`FilePickRequest::dialog`) and read the paths on a thread
  (`read_picked_files`); iOS: `UIDocumentPickerViewController` `asCopy` (`UTType` by extension, `public.data` for any
  file; UniformTypeIdentifiers loaded with `dlopen`); Android: `ACTION_OPEN_DOCUMENT` from the same headless fragment,
  `EXTRA_MIME_TYPES` from `MimeTypeMap` unless an extension has no type, the files handed to Rust opened
  (`Native.pickedFiles`), which reads their bytes into native memory, never through the Java heap; web: an
  `<input type=file>` without a canvas. The bytes and the name stay as they are (`finish_files`: no `fill_in`, whose
  renames serve images); a file larger than the request reads (at most `MAX_PICKED_FILE_BYTES`, 512 MiB, since its
  bytes must all fit in memory) answers with its name and size only (`PickedStatus::TooLarge`).
- **Folders** are not picked here: `Picker` and `FilePickRequest` never read a folder's contents. Apps ask for a
  folder's path with `FileDialog.openFolder` (`nsh/desktop`; Rust `FileDialog::open_folder`) and list it with
  `fs/promises` under the run-scoped grant (`file_dialog.rs`, `runtime/fs.rs`). The web has no folder pick.
- **Pixel-density variants**: an `ImageSource` carries `scales` (`ImageScales`, a `Copy` bitmask over `IMAGE_SCALES`,
  `[1, 1.5, 2, 3, 4]`) when a bundled asset ships `@Nx` siblings (of a JS `scales` list, the first `SCALES_READ`
  entries). The core picks the variant when it emits `MountItem::Image` (`ImageSource::uri_for`, for the source and the
  `placeholder`): React Native's rule, the smallest scale at least the surface's `pixel_ratio`, otherwise
  the largest, for `asset:/` URIs without a query or a fragment (a bundled file's name has neither). The backends load
  that URI as any other, so their caches and decoding are unchanged; the size in points still comes from the source, so
  layout never depends on the variant. When the pixel ratio changes (`apply_environment`: a window moved to another
  screen, browser zoom) only the images whose pick changes are marked `dirty::IMAGE` and sent again, with no relayout.
  The backends load a re-sent image as a new source, with its events: `onLoadStart`, `onLoad` (the variant's pixels, as
  for any source) or `onError`, then `onLoadEnd`. `Image.getSize` / `Image.prefetch` pick the same way, so a prefetch
  warms the bytes the views load; `getSize` returns the imported dimensions after a successful load, including when a variant has mismatched
  dimensions. Without imported dimensions it divides the variant's pixels by its scale.
  Every layer reads an `@<n>x` suffix by the same rule: ASCII digits with at most one decimal point (digits on both
  sides of it), a positive finite `f32` whose division of the largest bitmap dimension stays finite. Anything else
  (a sign, exponent, hexadecimal number, whitespace, `inf` or `NaN`, zero, or a tiny number that can overflow the
  division) is no density: the file is its pixels at 1x and does not suppress density variants of its own stem.
  The bundler finds the variants: its image `load` hook (`plugin.rs`) stats the fixed names `<stem>@<s>x.<ext>` for the
  scales of `IMAGE_SCALES` above 1 (no directory listing), only for bitmap imports without a density suffix
  (`logo@3x.png` probes nothing and ships alone; an SVG, drawn for the screen at any ratio, ships no variants). The ones
  found join `Bundle::assets`, so the dev server, `out/assets`, every package, `.nshpkg` and the web package's asset map
  carry them, and the module gains `scales` (1 first) only when there is one: an app without variants bundles byte for
  byte as before. Width and height still come from the imported file (with EXIF orientation applied for JPEG, PNG and
  WebP, and `irot` for HEIC, so rotated bitmaps lay out upright and match their variants); a variant that cannot be read
  fails the build as the imported file does, and one whose pixels are off that size times its scale by a pixel or more
  is warned about on `nsh::build`.
  Rust's `asset!` does the same for a crate image (`nsh-macros` `assets.rs`): `ImageAsset::scales` lists the siblings it
  finds (`assets!()` already ships the whole directory) and `include_bytes!`s them, so a changed variant rebuilds the
  crate. It reads each variant's size: one that cannot be read, or whose pixels are off, fails the build (a proc macro
  has errors only, where the bundler warns about the size). A proc macro cannot read nsh-core, so its `VARIANT_SCALES`
  repeats `IMAGE_SCALES` above 1: change them together.
- **SVG** (`nsh_core::svg`, cargo feature `svg`, which every native platform crate enables and `nsh-platform-web` never
  does: browsers draw SVG with `<img>`, and the tint mask works on it as on bitmaps). The decoders sniff the bytes
  (`svg::sniff`: `<svg` after a BOM, XML declaration, comments and doctype, or gzip) before their platform decoder and
  draw with resvg. iOS, macOS and Android draw for the requested pixel size, the view's longer side (the size bitmaps
  are downsampled to), with the SVG's shorter side that long (`svg::rasterize_covering`: shown in the view, an image's
  shorter side never exceeds it, so no resize mode, `cover` included, enlarges the raster; Android through
  `Native.svg`), and an image at its natural size at the screen's scale (`svg::rasterize_scaled`; `center` uses the SVG's
  intrinsic dimensions with the platform's existing fitting rules: iOS through the `UIImage`'s scale, Android
  through `ImageBox`, with unrounded dimensions carried separately from the whole-point load reports over JNI). Linux draws one at its
  size bucket (`svg::rasterize`, the longest side the bucket's: "Loading and memory"). Windows and GPUI
  draw once at `svg::OVERSAMPLE` (4) pixels per point, at most `svg::MAX_OVERSAMPLED_SIDE` (2048) a side
  (`svg::rasterize_oversampled`), since they cache one bitmap per location. The premultiplied RGBA raster then takes
  the bitmap path (blur, color matrix, tint through alpha, cache). `onLoad` and `Image.getSize` report the intrinsic
  size in whole points (`svg::size`: `width` / `height`, one of them plus the `viewBox`'s ratio, or the `viewBox`;
  `svg::reported_size` rounds it), measured off the main thread; layout and fitting use it unrounded, and a file
  name's `@2x` does not apply. The bundler sizes `.svg` imports with the same `svg::size` and warns (`nsh::build`)
  about animation (SMIL elements, CSS `animation` and `@keyframes`), an `<image>` that references a file, URL or
  nested SVG, and `<foreignObject>`, which the native rasterizer leaves out. A canvas draws an SVG as the raster its
  image load produced (its pixels are the loader's size, not necessarily the SVG's intrinsic points); draw it into an
  explicit destination rectangle rather than relying on the raster's pixel size. An SVG a Rust
  component shows as an icon is better drawn by `element::svg`, as vectors at the device's pixels and with
  `currentColor` the text color (`docs/dev/canvas.md` "SVGs"): it takes the same `ImageSrc` (`asset!("x.svg")`, which
  carries the SVG's size in points, read by `nsh-macros` from its root's `width` / `height` / `viewBox`; a URL; a
  file; `ImageSrc::svg_markup(text)` for the markup itself, a `data:` URI) and loads through the same loader. Like bitmaps,
  per-view backends draw an SVG at the view's size when it loads: a view that grows later scales that raster until
  the image loads again.
- **SVG is untrusted input** (a remote SVG is a document from the network), so `nsh_core::svg` bounds what reading and
  drawing one takes. It reads nothing outside the document: usvg gets no resources directory and an `<image>` resolver
  that reads inline raster `data:` images only (files, URLs and nested `data:image/svg+xml` documents resolve to
  nothing; the default resolver reads files and parses nested SVGs). `<text>` uses the system font database the
  platform's text engine uses, and raster `data:` images are decoded by resvg's `raster-images` feature. A nested SVG
  is refused rather than drawn because its tree and images would sit outside `MAX_BYTES` and the layer budget below.
  A document is at most `svg::MAX_BYTES` (16 MiB; a `.svgz` inflates that far and no further), its `<text>` is at
  most `svg::MAX_TEXT_CHARS` (64 Ki) characters as usvg expands `<use>`, `<tref>` and resource references (each
  reference counts what it copies; a clip path, mask, pattern, marker or filter lays out its text where it is used,
  and a marker once per vertex), and it is nested at most 1024 elements deep: usvg lays out and outlines every glyph
  while parsing, before the layer estimate runs. The system font database is scanned only when a document actually
  lays out text; an icon without `<text>` parses without it. A raster is at most
  `svg::MAX_SIDE` (8192) pixels a side and `svg::MAX_PIXELS` (16 Mi, 64 MiB of RGBA: a full-screen image on a 5K
  display fits) in all; a larger one is drawn smaller. resvg draws each isolated group (opacity, a mask, a clip path,
  filters, a blend mode) into a layer of its own, up to the canvas (with filters, about 5 × the canvas each way), and
  nested layers live at once, so a few hundred bytes of nested groups would take gigabytes: before drawing,
  `svg/layers.rs` walks the tree as resvg 0.51 draws it and adds up, along every nesting path, the layers, clip and
  mask pixmaps, the buffers of each filter (as many as filtra's own plan of it, a row of the image for each row of a
  convolve matrix), pattern tiles (not clamped) and each inline raster image's decoded area alive at once (a
  GIF's first frame, which may be larger than its logical screen, with its decoder buffers), and
  an SVG over `svg::MAX_LAYER_PIXELS` (64 Mi, four rasters' worth) or whose drawing visits more than a million nodes
  (shared patterns count each time they are drawn) is refused with an `svg::Error`. A panic in usvg or resvg is an
  `svg::Error` too (`catch_unwind`): the decoders run in GCD blocks and JNI functions, where an unwinding panic aborts.
  Android's decode threads also catch `OutOfMemoryError`, so a load that runs out of memory fails instead of hanging.
  For a character the text's font lacks, usvg reads the character map of every installed face, for each piece of text
  again. `svg/fonts.rs` picks the same face and remembers for the process what the faces have: the first searches
  (as many as go through the faces four times), then an index of every face's characters (about 100 KB). A thread makes
  the index, as that takes 25 to 60 ms and layout may be waiting for an inline SVG's size; until it is done, faces it
  has not reached are read as before. When usvg is upgraded, compare it with `text/fontdb.rs` there.
  usvg keeps the whole file of each face a document uses until the document is drawn. The faces of a collection, and the
  documents in memory at once, share one copy of a file. Once a document holds 128 MB of files beside its largest one
  (an emoji font may be more than that), the closest face it has stands in for one of another file, unless that is at
  most 2 MB, and another file is read only for a character none of them has. For a cluster its fonts have only the first
  character of (a letter with a mark, joined emoji), usvg tries every font with that character: up to 160 MB of files
  are read for that and for the small ones, and a document may do it some fifty times. Then the rest of the cluster is
  left out. On Apple's systems, whose fonts are larger, these are 320, 8 and 352 MB.

## Live image frames

Rust `ImageSrc::live_frame(mime, bytes)` reuses the native image renderer for
continuous encoded image previews. It carries bytes directly, without a blob URL
registry or file path. Its digest key has `;nsh-live=1;`, distinct from ordinary
images of the same bytes. The shared desktop decoded cache and macOS filtered
variants retain these entries only while display leases exist; their final lease
releases the pixels, GPU copies and natural-size metadata. iOS and Android skip
the decoded history cache for these sources. In-memory bytes bypass disk and
encoded download caches. Normal image caching is unchanged.

Changing the source or clearing/unmounting the image cancels its old waiter;
native source-generation/key checks prevent an obsolete decode from displaying.
An already executing platform decode can finish and release its temporary pixels.
Callers must bound encoded size and pixel dimensions at their ingress and coalesce
their transport to the latest frame, rather than enqueue a frame history. This is
an image preview path, not a video codec or a browser WebCodecs pipeline.
