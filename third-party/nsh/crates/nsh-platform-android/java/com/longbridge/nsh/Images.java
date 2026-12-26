package com.longbridge.nsh;

import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.os.Handler;
import android.os.Looper;
import android.util.LruCache;
import java.io.FileInputStream;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.ByteBuffer;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.atomic.AtomicLong;
import java.util.function.Consumer;
import java.util.function.LongSupplier;

/**
 * Loads images off the UI thread, decoded at (about) their display size,
 * cached in memory, with concurrent requests for the same image coalesced
 * (one download per URI, reporting progress) and downloads nobody waits
 * for cancelled. `Image.prefetch` / `getSize` keep the bytes they fetched
 * for the views that show them next, but not a file's, which may be written
 * again ({@link #check}). SVG images are drawn by the shared
 * rasterizer ({@link Native#svg}) at the requested size; their size is their
 * intrinsic size in points. A decode that runs out of memory fails like one
 * of bytes that are no image. A pixel buffer ({@code ImageSrc::rgba}) is no
 * file: its pixels are written into a bitmap of their size ({@link Pixels}),
 * with no decode.
 */
final class Images {
    /** {@code image}: null on errors. */
    interface Callback {
        void done(Image image, String error);

        /** Bytes downloaded so far, of {@code total} (0: unknown). */
        default void progress(long loaded, long total) {}

        /** The file of the image it got has other contents since: {@link #request} has them now. */
        default void changed(String uri) {}
    }

    /** The size of an image in pixels (an SVG's: in points), or an error. */
    interface InfoCallback {
        void done(int width, int height, String error);
    }

    /** A decoded image and the pixel size of its source (before downsampling; an SVG's: whole points). */
    static final class Image {
        /** A {@link Bitmap}, or an animated {@code Drawable} (started by the view). */
        final Object content;
        final int width, height;
        /** An SVG drawn into a bitmap: {@code width} and {@code height} are its size in points. */
        final boolean vector;
        /** Unrounded intrinsic SVG size in points, used for drawing. */
        final float intrinsicWidth, intrinsicHeight;

        // Only reusable bitmaps enter the shared budget. All owners change on the UI thread.
        private String cacheKey;
        /** The URI of the pixel buffer it shows (null: none): its cache entries go when the buffer does. */
        private String pixelSource;
        /** The version of the file it was read from ({@link #stamp}); null for other images. */
        private String stamp;
        private int owners;
        private long lease;

        /**
         * Whether its source has more pixels to show {@code side} pixels long (an SVG's shorter side) than it was
         * decoded with.
         */
        boolean coarserThan(int side) {
            boolean bitmap = content instanceof Bitmap;
            int w = bitmap ? ((Bitmap) content).getWidth() : ((android.graphics.drawable.Drawable) content).getIntrinsicWidth();
            int h = bitmap ? ((Bitmap) content).getHeight() : ((android.graphics.drawable.Drawable) content).getIntrinsicHeight();
            return vector ? Math.min(w, h) < side : Math.max(w, h) < Math.min(side, Math.max(width, height));
        }

        Image retain() {
            if (cacheKey != null) {
                if (owners == 0) {
                    lease = Native.holdImage(cacheKey, pixelSource, this, ((Bitmap) content).getAllocationByteCount());
                }
                owners++;
            }
            return this;
        }

        void release() {
            if (cacheKey != null && --owners == 0 && lease != 0) {
                long held = lease;
                lease = 0;
                Native.releaseImage(held);
            }
        }

        Image(Object content, int width, int height) {
            this(content, width, height, false, 0, 0);
        }

        Image(Object content, int width, int height, boolean vector, float intrinsicWidth, float intrinsicHeight) {
            this.content = content;
            this.width = width;
            this.height = height;
            this.vector = vector;
            this.intrinsicWidth = intrinsicWidth;
            this.intrinsicHeight = intrinsicHeight;
        }
    }

    /** Reads `asset:/…` URIs (APK assets or the dev server). */
    interface AssetReader {
        byte[] read(String uri);
    }

    /**
     * Retains the surface's native handle for one download ({@link Native#retain}; 0: none), on the UI thread, where
     * {@link NshView#destroy} frees it. The download's hooks below get it, and the download releases it after its
     * last use ({@link Native#release}), so the image threads never hold a handle destroy frees. Set by the mounter;
     * until then downloads have none.
     */
    LongSupplier retain = () -> 0;

    /**
     * Checks a redirect against the app's capabilities: the URL to go on to, or null. {@code handle}: the download's
     * own ({@link #retain}), or 0.
     */
    interface Redirects {
        String next(long handle, String base, String location);
    }

    /** Set by the mounter; until then no redirect is followed. */
    volatile Redirects redirects = (handle, base, location) -> null;

    /**
     * The bytes of an in-memory image ({@code data:} URIs, {@code blob:} URLs), or null. {@code handle}: the
     * download's own ({@link #retain}), or 0.
     */
    interface Inline {
        byte[] bytes(long handle, String uri);
    }

    /** Set by the mounter; until then in-memory images fail. */
    volatile Inline inline = (handle, uri) -> null;

    /**
     * The pixels of a pixel buffer a view shows ({@code ImageSrc::rgba}): its size, then its pixels written into a
     * bitmap of that size over {@code sample}. Each is false when no source holds it any more. {@code handle}: the
     * load's own ({@link #retain}), or 0.
     */
    interface Pixels {
        boolean size(long handle, String uri, int[] size);

        boolean fill(long handle, String uri, Bitmap bitmap, int sample);
    }

    /** Set by the mounter; until then pixel buffers fail. */
    volatile Pixels pixels = null;

    /**
     * The running app's disk cache of downloaded images ({@link Native#imageCacheLookup}). {@code handle}: the
     * download's own ({@link #retain}), or 0.
     */
    interface DiskCache {
        /** Fresh bytes ({@code byte[]}), a stale copy's conditional headers ({@code String[]}), or null. */
        Object lookup(long handle, String url);

        /**
         * Ends a download (status 0: failed) that was redirected to {@code redirects} (null: none); the cached
         * bytes to show, or null.
         */
        byte[] complete(long handle, String url, int status, String[] headers, byte[] body, String[] redirects);
    }

    /** Set by the mounter; until then nothing is kept on disk. */
    volatile DiskCache disk = null;

    /** The response headers the disk cache reads (lower case). */
    private static final String[] CACHE_HEADERS = {
        "cache-control", "expires", "date", "age", "etag", "last-modified", "vary", "pragma"
    };

    private static final int MAX_REDIRECTS = 20;
    /** The only {@code content:} URIs an image source reads: MediaStore items, as the core grants them. */
    private static final String MEDIA_STORE = "content://media/";

    /**
     * The stack of a {@link #POOL} thread. Reading and drawing an SVG recurses once per level, and one 1024 levels deep
     * is still read ({@code MAX_DEPTH} in {@code nsh_core::svg}): a chain of patterns that long takes 4 to 6 MB in a
     * release build, and a thread has 1 MB by default. Only the pages a decode touches take memory.
     */
    private static final long DECODE_STACK = 8 << 20;
    /** Decodes, and reads of bytes the engine holds ({@code data:} URIs, blobs): work that never waits on I/O. */
    private static final ExecutorService POOL = Executors.newFixedThreadPool(4, r -> {
        Thread t = new Thread(null, r, "nsh-images", DECODE_STACK);
        t.setDaemon(true);
        return t;
    });
    /**
     * Downloads and file and asset reads, apart from {@link #POOL} as in the shared loader
     * ({@code nsh_core::image::loader}, as many threads as its {@code DOWNLOADS}): a download can wait out its
     * timeouts, and one sharing the decodes' threads would hold back every decode queued behind it, an icon
     * whose bytes are in memory included.
     */
    private static final ExecutorService READS = Executors.newFixedThreadPool(6, r -> {
        Thread t = new Thread(r, "nsh-image-reads");
        t.setDaemon(true);
        return t;
    });
    /** Encoded images kept for `Image.prefetch` / `getSize` until a view decodes them. */
    private static final LruCache<String, byte[]> DATA = new LruCache<String, byte[]>(32 << 20) {
        @Override
        protected int sizeOf(String uri, byte[] bytes) {
            return bytes.length;
        }
    };
    /**
     * The version last seen of each file read ({@link #stamp}), by URI: its bitmaps are kept under it, so a file
     * written again is not shown from the ones of before. One dropped here costs a decode. UI thread.
     */
    private static final LruCache<String, String> STAMPS = new LruCache<>(4096);

    /** Drops prefetched encoded bytes. Decoded bitmaps are trimmed by the shared Rust budget. */
    static void clearCaches() {
        DATA.evictAll();
    }

    /** Progress reports at most this often (ms). */
    private static final long PROGRESS_INTERVAL = 100;

    private final Handler main = new Handler(Looper.getMainLooper());
    private final AssetReader assets;
    /** Opens MediaStore items ({@code content://media/…}); null where there is none (a test). */
    private final android.content.ContentResolver resolver;
    /** Decodes waiting for their bytes, or decoding, by cache key. */
    private final HashMap<String, Inflight> inflight = new HashMap<>();
    /** Downloads (or reads), one per URI. */
    private final HashMap<String, Download> downloads = new HashMap<>();

    private static final class Inflight {
        final String key;
        final String uri;
        final int maxPx, coverWidth, coverHeight, blurPx;
        final List<Callback> waiters = new ArrayList<>();
        /** The version of the file its bytes are of, once read; null for other images. */
        String stamp;
        /** A pixel buffer's copy into a bitmap ({@link #copyPixels}); null for other images, which download. */
        Future<?> task;
        /** The copy's own native handle, released once: by the copy, or by a cancel that comes first. */
        final AtomicLong handle = new AtomicLong();

        Inflight(String key, String uri, int maxPx, int coverWidth, int coverHeight, int blurPx) {
            this.key = key;
            this.uri = uri;
            this.maxPx = maxPx;
            this.coverWidth = coverWidth;
            this.coverHeight = coverHeight;
            this.blurPx = blurPx;
        }
    }

    private static final class Download {
        final List<Inflight> requests = new ArrayList<>();
        final List<InfoCallback> infos = new ArrayList<>();
        Future<?> task;
        /**
         * The download's own native handle ({@link #retain}; 0: none), released once: by its task, which takes it as
         * it starts and releases it when it ends, or by a cancel that comes first (the task then never runs, or finds
         * 0).
         */
        final AtomicLong handle = new AtomicLong();
        /** The version of the file it reads, taken before its bytes; null for other images. */
        volatile String stamp;
        /** The connection it is on, while it has one. */
        private HttpURLConnection connection;
        private boolean cancelled;

        /** On its thread, before it connects: false when it was cancelled. */
        synchronized boolean connecting(HttpURLConnection c) {
            if (!cancelled) connection = c;
            return !cancelled;
        }

        /** On its thread: it is done with its connection. */
        synchronized void disconnected() {
            connection = null;
        }

        synchronized boolean cancelled() {
            return cancelled;
        }

        /**
         * Ends it. An interrupt does not wake a thread waiting for a server, which would keep one of {@link #READS}
         * from the images that show now for as long as the server takes: closing its connection does.
         */
        synchronized void cancel() {
            cancelled = true;
            task.cancel(true);
            HttpURLConnection c = connection;
            connection = null;
            // Off the UI thread: it closes a socket.
            if (c != null) POOL.execute(c::disconnect);
        }
    }

    Images(AssetReader assets) {
        this(assets, null);
    }

    Images(AssetReader assets, android.content.ContentResolver resolver) {
        this.assets = assets;
        this.resolver = resolver;
    }

    /** Fits SVG documents in a square icon slot on the image threads. */
    Future<?> loadSvgIcons(String[] documents, int size, Consumer<Bitmap[]> done) {
        return POOL.submit(() -> {
            Bitmap[] icons = new Bitmap[documents.length];
            int[] dimensions = new int[2 * documents.length];
            try {
                byte[][] rasters = Native.svgIcons(documents, size, dimensions);
                if (rasters != null) {
                    for (int i = 0; i < rasters.length; i++) {
                        if (rasters[i] != null) {
                            icons[i] = bitmapFromRgba(rasters[i], dimensions[2 * i], dimensions[2 * i + 1]);
                        }
                    }
                }
            } catch (OutOfMemoryError e) {
                // An icon that cannot be decoded falls back to the platform drawable.
            }
            main.post(() -> done.accept(icons));
        });
    }

    /**
     * The size requested for a view that has none yet (an app sizing it from {@code onLoad}'s natural size): an SVG
     * drawn at its intrinsic size, a bitmap decoded to at most the display's longer side.
     */
    static final int UNSIZED = -1;
    /**
     * The size requested for a view that shows the image at its own size ({@code objectFit: none}), whatever the
     * view's: an SVG drawn at its intrinsic size, a bitmap decoded pixel for pixel, as far as a bitmap may hold
     * ({@link #pixelSample}).
     */
    static final int NATURAL = -2;

    static String key(String uri, int maxPx, int coverWidth, int coverHeight, int blurPx) {
        String size = coverWidth != 0 ? maxPx + "c" + coverWidth + "x" + coverHeight : String.valueOf(maxPx);
        return blurPx > 0 ? size + "@" + blurPx + "@" + uri : size + "@" + uri;
    }

    /** The cache key of a load: a pixel buffer's bitmap is the same for every view size, so its key has none. */
    private static String key(String uri, int maxPx, int coverWidth, int coverHeight, int blurPx, boolean pixels) {
        return pixels ? key(uri, 0, 0, 0, blurPx) : key(uri, maxPx, coverWidth, coverHeight, blurPx);
    }

    /**
     * Requests `uri` decoded to at most `maxPx` on its longer side, blurred
     * by `blurPx`: a cached bitmap at once, or null and a callback later.
     * Animated images are not cached (each view plays its own).
     */
    Image request(String uri, int maxPx, int blurPx, Callback callback) {
        return request(uri, maxPx, 0, 0, blurPx, false, callback);
    }

    /**
     * As {@link #request(String, int, int, Callback)}, for a view {@code coverWidth} × {@code coverHeight} pixels that
     * the image covers (both 0: it does not): decoded large enough to fill it ({@link CoverDecode#side}).
     * {@code pixels}: {@code uri} is a pixel buffer's ({@code ImageSrc::rgba}), whose pixels are copied into a bitmap
     * at their own size ({@link #pixelSample}), whatever the view's.
     */
    Image request(String uri, int maxPx, int coverWidth, int coverHeight, int blurPx, boolean pixels, Callback callback) {
        String key = key(uri, maxPx, coverWidth, coverHeight, blurPx, pixels);
        boolean file = !pixels && isFile(uri);
        Image cached = Native.cachedImage(file ? stamped(key, STAMPS.get(uri)) : key);
        if (cached != null) {
            // Shown at once, whatever the file has now: the UI thread reads no disk.
            if (file) check(uri, cached.stamp, java.util.Collections.singletonList(callback));
            return cached;
        }
        Inflight existing = inflight.get(key);
        if (existing != null) {
            existing.waiters.add(callback);
            return null;
        }
        Inflight request = new Inflight(key, uri, maxPx, coverWidth, coverHeight, blurPx);
        request.waiters.add(callback);
        inflight.put(key, request);
        if (pixels) copyPixels(request);
        else fetch(uri, request, null);
        return null;
    }

    /** Whether {@code uri} names a file of the device ({@link #read}'s last case), which may be written again. */
    private static boolean isFile(String uri) {
        return uri.startsWith("/") || uri.startsWith("file:");
    }

    /** The cache key of a file's image: a file written again has others. */
    private static String stamped(String key, String stamp) {
        return stamp == null ? key : key + "#" + stamp;
    }

    /** What tells the contents of file {@code uri} from those it had before; null when it cannot be read. */
    private static String stamp(String uri) {
        try {
            android.system.StructStat stat = android.system.Os.stat(filePath(uri));
            long nanos = android.os.Build.VERSION.SDK_INT >= 27 ? stat.st_mtim.tv_nsec : 0;
            // The inode: a file moved over this one may be as long and as old.
            return stat.st_size + ":" + stat.st_ino + ":" + stat.st_mtime + "." + nanos;
        } catch (java.io.IOException | android.system.ErrnoException e) {
            return null;
        }
    }

    /**
     * Tells {@code shown}, which got the image of version {@code old} of file {@code uri}, when the file has another
     * one. Not on {@link #READS}, where it would wait behind downloads. One that is gone leaves its image.
     */
    private void check(String uri, String old, List<Callback> shown) {
        POOL.execute(() -> {
            String now = stamp(uri);
            if (now == null || now.equals(old)) return;
            main.post(() -> {
                STAMPS.put(uri, now);
                for (Callback callback : shown) callback.changed(uri);
            });
        });
    }

    /** Copies the pixel buffer of {@code request} into a bitmap on the image threads, then finishes it. */
    private void copyPixels(Inflight request) {
        request.handle.set(retain.getAsLong());
        request.task = POOL.submit(() -> {
            long handle = request.handle.getAndSet(0);
            Image image = null;
            String error = null;
            try {
                image = pixelImage(pixels, handle, request.uri, request.blurPx);
                if (image == null) error = "no pixels for " + request.uri;
            } catch (Exception | OutOfMemoryError e) {
                error = String.valueOf(e);
            } finally {
                if (handle != 0) Native.release(handle);
            }
            uploadSoon(image);
            Image result = image;
            String message = error;
            main.post(() -> finish(request, result, message));
        });
    }

    /** The bitmap of pixel buffer {@code uri}, blurred by {@code blurPx}; null when no source holds it any more. */
    static Image pixelImage(Pixels pixels, long handle, String uri, int blurPx) {
        int[] size = new int[2];
        if (pixels == null || !pixels.size(handle, uri, size)) return null;
        int sample = pixelSample(size[0], size[1]);
        Bitmap bitmap = Bitmap.createBitmap(
                Math.max(1, size[0] / sample), Math.max(1, size[1] / sample), Bitmap.Config.ARGB_8888);
        if (!pixels.fill(handle, uri, bitmap, sample)) {
            bitmap.recycle();
            return null;
        }
        if (blurPx > 0) bitmap = Blur.blurred(bitmap, blurPx);
        Image image = new Image(bitmap, size[0], size[1]);
        image.pixelSource = uri;
        return image;
    }

    /**
     * How many of a {@code width} × {@code height} pixel buffer's pixels a side make one of its bitmap's: 1, a buffer
     * is shown as it is, unless it is past what a bitmap may hold ({@link CoverDecode#MAX_SIDE},
     * {@link CoverDecode#MAX_BYTES}), which the view could not draw.
     */
    static int pixelSample(int width, int height) {
        int sample = 1;
        while (Math.max(width, height) / sample > CoverDecode.MAX_SIDE
                || (long) (width / sample) * (height / sample) * 4 > CoverDecode.MAX_BYTES) {
            sample *= 2;
        }
        return sample;
    }

    /** The sample size to decode a {@code width} × {@code height} image with, for a view as {@link CoverDecode#sample}'s. */
    private static int sample(int width, int height, int maxPx, int coverWidth, int coverHeight) {
        if (maxPx == NATURAL) return pixelSample(width, height);
        return CoverDecode.sample(width, height, maxPx, coverWidth, coverHeight);
    }

    /** `Image.getSize` / `prefetch`: the size of `uri` in pixels (an SVG's: in points), keeping its bytes. */
    void info(String uri, InfoCallback callback) {
        fetch(uri, null, callback);
    }

    /** Gets the bytes of `uri` to decode `request` or answer `info`. */
    private void fetch(String uri, Inflight request, InfoCallback info) {
        byte[] data = DATA.get(uri);
        if (data != null) {
            serve(uri, data, request, info);
            return;
        }
        Download download = downloads.get(uri);
        if (download == null) {
            download = new Download();
            download.handle.set(retain.getAsLong());
            downloads.put(uri, download);
            Download started = download;
            download.task = (inMemory(uri) ? POOL : READS).submit(() -> {
                long handle = started.handle.getAndSet(0);
                byte[] bytes = null;
                String error = null;
                try {
                    // First: bytes written in between are then found to be newer.
                    if (isFile(uri)) started.stamp = stamp(uri);
                    bytes = read(uri, started, handle);
                } catch (Exception e) {
                    error = String.valueOf(e);
                } finally {
                    if (handle != 0) Native.release(handle);
                }
                byte[] result = bytes;
                String message = error;
                main.post(() -> bytesReady(uri, started, result, message));
            });
        }
        if (request != null) download.requests.add(request);
        if (info != null) download.infos.add(info);
    }

    /** Bytes the engine holds ({@link #read}): reading them waits on no network or disk. */
    private static boolean inMemory(String uri) {
        return uri.startsWith("data:") || uri.startsWith("blob:");
    }

    private void bytesReady(String uri, Download download, byte[] bytes, String error) {
        if (downloads.get(uri) != download) return;
        downloads.remove(uri);
        // A file is read again: that is no download, and it may have been written since.
        if (bytes != null && !download.infos.isEmpty() && !isFile(uri)) DATA.put(uri, bytes);
        if (download.stamp != null) STAMPS.put(uri, download.stamp);
        for (Inflight request : download.requests) {
            request.stamp = download.stamp;
            if (bytes != null) serve(uri, bytes, request, null);
            else finish(request, null, error);
        }
        for (InfoCallback info : download.infos) {
            if (bytes != null) serve(uri, bytes, null, info);
            else info.done(0, 0, error);
        }
    }

    /** Decodes `bytes` for `request` (off the UI thread), or reads their size for `info`. */
    private void serve(String uri, byte[] bytes, Inflight request, InfoCallback info) {
        if (info != null) {
            // An SVG's size takes parsing it, a photo's reading its EXIF orientation: measured on the image threads.
            POOL.submit(() -> {
                int[] size = new int[4];
                try {
                    if (maybeSvg(bytes) && Native.svg(bytes, -1, 0, size, new float[2]) != null) {
                        main.post(() -> info.done(size[2], size[3], null));
                        return;
                    }
                } catch (Throwable e) {
                    String error = String.valueOf(e);
                    main.post(() -> info.done(0, 0, error));
                    return;
                }
                int[] pixels = bitmapSize(bytes);
                main.post(() -> {
                    if (pixels != null) info.done(pixels[0], pixels[1], null);
                    else info.done(0, 0, "cannot read the size of " + uri);
                });
            });
            return;
        }
        if (request == null || inflight.get(request.key) != request) return;
        boolean unsized = request.maxPx == UNSIZED;
        int svgPx = Math.max(request.maxPx, 0), blurPx = request.blurPx;
        int maxPx = unsized ? displayPx() : request.maxPx;
        int coverWidth = unsized ? 0 : request.coverWidth, coverHeight = unsized ? 0 : request.coverHeight;
        POOL.submit(() -> {
            Image image = null;
            String error = null;
            try {
                image = maybeSvg(bytes) ? decodeSvg(bytes, svgPx, blurPx) : null;
                if (image == null && animated(bytes)) image = decodeAnimated(bytes, maxPx, coverWidth, coverHeight);
                if (image == null) image = decode(bytes, maxPx, coverWidth, coverHeight, blurPx);
                if (image == null) error = "cannot decode " + uri;
            } catch (Exception | OutOfMemoryError e) {
                error = String.valueOf(e);
            }
            uploadSoon(image);
            Image result = image;
            String message = error;
            main.post(() -> finish(request, result, message));
        });
    }

    /**
     * Starts uploading a decoded bitmap on the render thread, which does it while the UI thread gets to the
     * frame that shows it, instead of in that frame.
     */
    private static void uploadSoon(Image image) {
        if (image != null && image.content instanceof Bitmap) ((Bitmap) image.content).prepareToDraw();
    }

    /** The pixel size in a bitmap's header, as the image is shown ({@link #decode}); null when it has none. */
    private static int[] bitmapSize(byte[] bytes) {
        BitmapFactory.Options bounds = new BitmapFactory.Options();
        bounds.inJustDecodeBounds = true;
        BitmapFactory.decodeByteArray(bytes, 0, bytes.length, bounds);
        int width = bounds.outWidth, height = bounds.outHeight;
        if (width <= 0 || height <= 0) return null;
        return Picker.turned(orientation(bytes, bounds)) ? new int[] {height, width} : new int[] {width, height};
    }

    /** Download progress for the views waiting for `download`'s decodes. */
    private void progress(Download download, long loaded, long total) {
        for (Inflight request : download.requests) {
            if (inflight.get(request.key) != request) continue;
            for (Callback c : request.waiters) c.progress(loaded, total);
        }
    }

    /**
     * Text starting with {@code <} (after a byte order mark and white space), or gzip: maybe an SVG, which
     * {@link Native#svg} decides. Bitmap formats start otherwise.
     */
    private static boolean maybeSvg(byte[] b) {
        if (b.length > 1 && (b[0] & 0xff) == 0x1f && (b[1] & 0xff) == 0x8b) return true;
        int i = b.length >= 3 && (b[0] & 0xff) == 0xef && (b[1] & 0xff) == 0xbb && (b[2] & 0xff) == 0xbf ? 3 : 0;
        while (i < b.length && (b[i] == ' ' || b[i] == '\t' || b[i] == '\r' || b[i] == '\n')) i++;
        return i < b.length && b[i] == '<';
    }

    /**
     * An SVG drawn for a view {@code maxPx} long, its shorter side that long (0: its intrinsic size at the display's
     * density); null if it is none.
     */
    private static Image decodeSvg(byte[] bytes, int maxPx, int blurPx) {
        int[] size = new int[4];
        float density = android.content.res.Resources.getSystem().getDisplayMetrics().density;
        float[] intrinsic = new float[2];
        byte[] pixels = Native.svg(bytes, maxPx, density, size, intrinsic);
        if (pixels == null) return null;
        Bitmap bitmap = bitmapFromRgba(pixels, size[0], size[1]);
        if (blurPx > 0) bitmap = Blur.blurred(bitmap, blurPx);
        return new Image(bitmap, size[2], size[3], true, intrinsic[0], intrinsic[1]);
    }

    private static Bitmap bitmapFromRgba(byte[] pixels, int width, int height) {
        Bitmap bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888);
        bitmap.copyPixelsFromBuffer(ByteBuffer.wrap(pixels));
        return bitmap;
    }

    /** GIF, animated WebP (VP8X with the animation flag) or APNG (acTL). */
    private static boolean animated(byte[] b) {
        if (b.length > 6 && b[0] == 'G' && b[1] == 'I' && b[2] == 'F') return true;
        if (b.length > 21 && b[0] == 'R' && b[1] == 'I' && b[2] == 'F' && b[3] == 'F'
                && b[8] == 'W' && b[9] == 'E' && b[10] == 'B' && b[11] == 'P'
                && b[12] == 'V' && b[13] == 'P' && b[14] == '8' && b[15] == 'X') {
            return (b[20] & 0x02) != 0;
        }
        if (b.length > 8 && (b[0] & 0xff) == 0x89 && b[1] == 'P' && b[2] == 'N' && b[3] == 'G') {
            // acTL comes before the first IDAT.
            for (int i = 8; i + 8 < b.length; ) {
                int length = ((b[i] & 0xff) << 24) | ((b[i + 1] & 0xff) << 16) | ((b[i + 2] & 0xff) << 8) | (b[i + 3] & 0xff);
                String type = new String(b, i + 4, 4, java.nio.charset.StandardCharsets.US_ASCII);
                if (type.equals("acTL")) return true;
                if (type.equals("IDAT") || length < 0) return false;
                i += 12 + length;
            }
        }
        return false;
    }

    /**
     * An animated drawable, downsampled like bitmaps: GIFs below API 30 from
     * a Movie, the rest from API 28 (null before it: the first frame shows).
     */
    private static Image decodeAnimated(byte[] bytes, int maxPx, int coverWidth, int coverHeight)
            throws java.io.IOException {
        // Android 9 aborts on a GIF played as an AnimatedImageDrawable (docs/dev/pitfalls.md, "Android 9, GIFs"):
        // a Movie decodes on the thread that draws it, so a GIF below API 30 is played from a movie of its own.
        boolean gif = bytes.length > 3 && bytes[0] == 'G' && bytes[1] == 'I' && bytes[2] == 'F';
        if (gif && android.os.Build.VERSION.SDK_INT < 30) {
            MovieDrawable drawable = MovieDrawable.open(bytes);
            if (drawable == null) return null;
            return new Image(drawable, drawable.width, drawable.height);
        }
        if (android.os.Build.VERSION.SDK_INT < 28) return null;
        android.graphics.ImageDecoder.Source source =
                android.graphics.ImageDecoder.createSource(java.nio.ByteBuffer.wrap(bytes));
        int[] size = new int[2];
        android.graphics.drawable.Drawable d = android.graphics.ImageDecoder.decodeDrawable(source, (decoder, info, src) -> {
            size[0] = info.getSize().getWidth();
            size[1] = info.getSize().getHeight();
            // Its frames keep their sampled size where it does not fill the view: scaling each one costs every frame.
            int[] exact = coverWidth > 0 ? CoverDecode.size(size[0], size[1], maxPx, coverWidth, coverHeight) : null;
            if (exact != null) decoder.setTargetSize(exact[0], exact[1]);
            else decoder.setTargetSampleSize(sample(size[0], size[1], maxPx, coverWidth, coverHeight));
        });
        return d instanceof android.graphics.drawable.AnimatedImageDrawable ? new Image(d, size[0], size[1]) : null;
    }

    /**
     * A GIF played from a {@link android.graphics.Movie}: each draw shows the frame at the time since the start,
     * and a running one invalidates itself to draw the next. The encoded bytes stay with it so another view can
     * decode a movie of its own: one movie has one clock, and one drawable has one callback.
     */
    static final class MovieDrawable extends android.graphics.drawable.Drawable
            implements android.graphics.drawable.Animatable {
        private final byte[] gif;
        private final android.graphics.Movie movie;
        private final int width;
        private final int height;
        private final android.graphics.Paint paint = new android.graphics.Paint();
        private long startedAt;
        private boolean running;

        private MovieDrawable(byte[] gif, android.graphics.Movie movie) {
            this.gif = gif;
            this.movie = movie;
            this.width = movie.width();
            this.height = movie.height();
        }

        /** A drawable for {@code gif}, or null when those bytes are not a GIF {@link android.graphics.Movie} can play. */
        static MovieDrawable open(byte[] gif) {
            android.graphics.Movie movie = android.graphics.Movie.decodeByteArray(gif, 0, gif.length);
            if (movie == null || movie.width() <= 0 || movie.height() <= 0) return null;
            return new MovieDrawable(gif, movie);
        }

        /**
         * {@link Images#finish} copies a drawable per waiting view through this. The copy decodes its own movie
         * from the same bytes.
         */
        @Override
        public android.graphics.drawable.Drawable.ConstantState getConstantState() {
            return new State(gif);
        }

        private static final class State extends android.graphics.drawable.Drawable.ConstantState {
            private final byte[] gif;

            State(byte[] gif) {
                this.gif = gif;
            }

            @Override
            public android.graphics.drawable.Drawable newDrawable() {
                MovieDrawable copy = open(gif);
                if (copy == null) throw new IllegalStateException("cannot copy GIF");
                return copy;
            }

            @Override
            public int getChangingConfigurations() {
                return 0;
            }
        }

        @Override
        public void draw(android.graphics.Canvas canvas) {
            android.graphics.Rect bounds = getBounds();
            int duration = movie.duration();
            long elapsed = running ? android.os.SystemClock.uptimeMillis() - startedAt : 0;
            movie.setTime(duration > 0 ? (int) (elapsed % duration) : 0);
            canvas.save();
            canvas.translate(bounds.left, bounds.top);
            canvas.scale(bounds.width() / (float) width, bounds.height() / (float) height);
            movie.draw(canvas, 0, 0, paint);
            canvas.restore();
            if (running) invalidateSelf();
        }

        @Override
        public int getIntrinsicWidth() {
            return width;
        }

        @Override
        public int getIntrinsicHeight() {
            return height;
        }

        @Override
        public void setAlpha(int alpha) {
            paint.setAlpha(alpha);
        }

        @Override
        public void setColorFilter(android.graphics.ColorFilter filter) {
            paint.setColorFilter(filter);
        }

        @Override
        public int getOpacity() {
            return android.graphics.PixelFormat.TRANSLUCENT;
        }

        @Override
        public void start() {
            if (running) return;
            running = true;
            startedAt = android.os.SystemClock.uptimeMillis();
            invalidateSelf();
        }

        @Override
        public void stop() {
            running = false;
        }

        @Override
        public boolean isRunning() {
            return running;
        }
    }

    /** `callback` no longer wants `uri`; cancels the load if nobody does. */
    void cancel(String uri, int maxPx, int blurPx, Callback callback) {
        cancel(uri, maxPx, 0, 0, blurPx, false, callback);
    }

    /**
     * As {@link #cancel(String, int, int, Callback)}, for a load requested for a covering view, or of a pixel buffer
     * ({@code pixels}), as {@link #request(String, int, int, int, int, boolean, Callback)} was.
     */
    void cancel(String uri, int maxPx, int coverWidth, int coverHeight, int blurPx, boolean pixels, Callback callback) {
        String key = key(uri, maxPx, coverWidth, coverHeight, blurPx, pixels);
        Inflight request = inflight.get(key);
        if (request == null) return;
        request.waiters.remove(callback);
        if (!request.waiters.isEmpty()) return;
        inflight.remove(key);
        if (request.task != null) {
            request.task.cancel(false);
            // A copy cancelled before it started never takes its handle.
            long handle = request.handle.getAndSet(0);
            if (handle != 0) Native.release(handle);
            return;
        }
        Download download = downloads.get(uri);
        if (download == null) return;
        download.requests.remove(request);
        if (download.requests.isEmpty() && download.infos.isEmpty()) {
            download.cancel();
            downloads.remove(uri);
            // A task cancelled before it started never takes its handle.
            long handle = download.handle.getAndSet(0);
            if (handle != 0) Native.release(handle);
        }
    }

    private void finish(Inflight request, Image image, String error) {
        if (inflight.get(request.key) != request) return;
        inflight.remove(request.key);
        if (image != null && image.content instanceof Bitmap) {
            // Another surface may have finished the same variant while this one decoded.
            String key = stamped(request.key, request.stamp);
            Image cached = Native.cachedImage(key);
            if (cached != null) image = cached;
            image.cacheKey = key;
            image.stamp = request.stamp;
            image.retain();
        }
        // Shown now: the encoded bytes are not needed any more.
        if (image != null) DATA.remove(request.uri);
        try {
            for (int i = 0; i < request.waiters.size(); i++) {
                Image shared = image;
                // Each view plays its own animation.
                if (i > 0 && image != null && image.content instanceof android.graphics.drawable.Drawable) {
                    android.graphics.drawable.Drawable.ConstantState state =
                            ((android.graphics.drawable.Drawable) image.content).getConstantState();
                    if (state != null) shared = new Image(state.newDrawable(), image.width, image.height);
                }
                request.waiters.get(i).done(shared, error);
            }
        } finally {
            if (image != null) image.release();
        }
        // The file may have been written since it was looked at: while it was read, or before a view joined the load.
        if (image != null && request.stamp != null) {
            check(request.uri, request.stamp, request.waiters);
        }
    }

    /** Reads `uri` (off the UI thread) with the download's own native `handle` (0: none), reporting progress. */
    private byte[] read(String uri, Download download, long handle) throws Exception {
        // Their bytes are in the engine, which hands them over by URI.
        if (inMemory(uri)) {
            byte[] bytes = inline.bytes(handle, uri);
            if (bytes == null) {
                throw new java.io.IOException(uri.startsWith("blob:")
                        ? "no blob for " + uri + " (revoked?)"
                        : "malformed data: URI");
            }
            return bytes;
        }
        if (uri.startsWith("asset:/")) {
            byte[] bytes = assets.read(uri);
            if (bytes == null) throw new java.io.FileNotFoundException(uri);
            return bytes;
        }
        if (uri.startsWith("http://") || uri.startsWith("https://")) {
            // Through the disk cache: a fresh copy is all it takes, a stale
            // one is revalidated (its conditions sent).
            DiskCache disk = this.disk;
            Object cached = disk != null ? disk.lookup(handle, uri) : null;
            if (cached instanceof byte[]) return (byte[]) cached;
            String[] conditions = cached instanceof String[] ? (String[]) cached : null;
            HttpURLConnection c = null;
            String url = uri;
            // The redirects followed: the disk cache keeps them with the copy
            // and checks them again before it serves it.
            java.util.ArrayList<String> followed = new java.util.ArrayList<>();
            try {
                // Redirects are followed here, one hop at a time: a hop the app is
                // not granted is never requested.
                for (int hops = 0; ; hops++) {
                    c = (HttpURLConnection) new URL(url).openConnection();
                    if (!download.connecting(c)) throw new java.io.InterruptedIOException("cancelled");
                    c.setInstanceFollowRedirects(false);
                    c.setConnectTimeout(30_000);
                    c.setReadTimeout(60_000);
                    if (conditions != null) {
                        for (int i = 0; i + 1 < conditions.length; i += 2) c.setRequestProperty(conditions[i], conditions[i + 1]);
                    }
                    int code;
                    try {
                        code = c.getResponseCode();
                    } catch (java.io.IOException e) {
                        if (download.cancelled()) throw e;
                        // Offline: a stale copy may serve.
                        byte[] stale = disk != null ? disk.complete(handle, uri, 0, null, null, null) : null;
                        if (stale != null) return stale;
                        throw e;
                    }
                    if (code != 301 && code != 302 && code != 303 && code != 307 && code != 308) break;
                    String location = c.getHeaderField("Location");
                    c.disconnect();
                    if (location == null || hops >= MAX_REDIRECTS) throw new java.io.IOException("redirect from " + url);
                    String next = redirects.next(handle, url, location);
                    if (next == null) {
                        // The disk cache's copy of the URL came through this
                        // redirect too: it drops it (a 3xx ends the load).
                        if (disk != null) disk.complete(handle, uri, code, null, null, null);
                        throw new java.io.IOException("redirect to " + location + " is not granted");
                    }
                    url = next;
                    followed.add(next);
                }
                String[] hops = followed.isEmpty() ? null : followed.toArray(new String[0]);
                int status = c.getResponseCode();
                if (status == 304 || status >= 400) {
                    byte[] served = disk != null
                            ? disk.complete(handle, uri, status, cacheHeaders(c), null, hops)
                            : null;
                    if (served != null) return served;
                    throw new java.io.IOException("HTTP " + status);
                }
                long total = Math.max(0, c.getContentLengthLong());
                InputStream in = c.getInputStream();
                java.io.ByteArrayOutputStream out = new java.io.ByteArrayOutputStream(total > 0 ? (int) Math.min(total, 1 << 26) : 1 << 16);
                byte[] buffer = new byte[1 << 15];
                long last = 0;
                for (int n; (n = in.read(buffer)) > 0; ) {
                    out.write(buffer, 0, n);
                    long now = android.os.SystemClock.uptimeMillis();
                    long loaded = out.size();
                    if (now - last >= PROGRESS_INTERVAL || loaded == total) {
                        last = now;
                        main.post(() -> progress(download, loaded, total));
                    }
                }
                byte[] bytes = out.toByteArray();
                if (disk != null) disk.complete(handle, uri, status, cacheHeaders(c), bytes, hops);
                return bytes;
            } finally {
                download.disconnected();
                if (c != null) c.disconnect();
            }
        }
        if (uri.regionMatches(true, 0, "content:", 0, 8)) {
            // MediaStore items only, as the core grants them (#4075): the
            // provider checks the app's own READ_MEDIA_* permission. Any other
            // provider's URI is refused here too, never read as a path.
            if (resolver == null || !uri.regionMatches(true, 0, MEDIA_STORE, 0, MEDIA_STORE.length())) {
                throw new java.io.FileNotFoundException(uri);
            }
            // The core matches the prefix in any case; the resolver needs it
            // as Android writes it.
            android.net.Uri item = android.net.Uri.parse(uri).buildUpon().scheme("content").authority("media").build();
            try (InputStream in = resolver.openInputStream(item)) {
                if (in == null) throw new java.io.FileNotFoundException(uri);
                return Net.readAll(in);
            }
        }
        try (InputStream in = new FileInputStream(filePath(uri))) {
            return Net.readAll(in);
        }
    }

    /** The path of file {@code uri}, a path or a {@code file:} URL. */
    private static String filePath(String uri) throws java.io.IOException {
        if (!uri.startsWith("file:")) return uri;
        // A `file:` source reads the URL's decoded path, as the core
        // checked it — never the raw string minus its scheme.
        String path;
        try {
            java.net.URI parsed = new java.net.URI(uri);
            String host = parsed.getHost();
            if (host != null && !host.isEmpty() && !host.equals("localhost")) {
                throw new java.io.FileNotFoundException(uri);
            }
            path = parsed.getPath();
        } catch (java.net.URISyntaxException e) {
            throw new java.io.IOException("malformed file URI: " + uri, e);
        }
        if (path == null) throw new java.io.FileNotFoundException(uri);
        return path;
    }

    /** The headers of {@code c}'s response the disk cache reads, as names and values. */
    private static String[] cacheHeaders(HttpURLConnection c) {
        List<String> pairs = new ArrayList<>();
        for (java.util.Map.Entry<String, List<String>> e : c.getHeaderFields().entrySet()) {
            if (e.getKey() == null) continue;
            String name = e.getKey().toLowerCase(java.util.Locale.ROOT);
            for (String wanted : CACHE_HEADERS) {
                if (!wanted.equals(name)) continue;
                for (String value : e.getValue()) {
                    pairs.add(name);
                    pairs.add(value);
                }
            }
        }
        return pairs.toArray(new String[0]);
    }

    /** The display's longer side, in pixels. */
    private static int displayPx() {
        android.util.DisplayMetrics metrics = android.content.res.Resources.getSystem().getDisplayMetrics();
        return Math.max(1, Math.max(metrics.widthPixels, metrics.heightPixels));
    }

    /** The least a contained image's decode is scaled down to save (bytes): icons keep their sampled size. */
    private static final int SCALE_SAVES = 256 << 10;

    /** The EXIF orientation of a still image whose header is {@code bounds}: GIF and BMP files have none. */
    private static int orientation(byte[] bytes, BitmapFactory.Options bounds) {
        String type = bounds.outMimeType;
        return "image/gif".equals(type) || "image/bmp".equals(type) ? 1 : Picker.orientation(bytes);
    }

    /**
     * A still image, upright: BitmapFactory leaves a photo as the camera stored it, which is on its side for a phone
     * held up.
     */
    private static Image decode(byte[] bytes, int maxPx, int coverWidth, int coverHeight, int blurPx) {
        BitmapFactory.Options bounds = new BitmapFactory.Options();
        bounds.inJustDecodeBounds = true;
        BitmapFactory.decodeByteArray(bytes, 0, bytes.length, bounds);
        if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return null;
        int orientation = orientation(bytes, bounds);
        boolean turned = Picker.turned(orientation);
        // As it is shown; the bitmap below is as it is stored until it is turned.
        int width = turned ? bounds.outHeight : bounds.outWidth, height = turned ? bounds.outWidth : bounds.outHeight;
        BitmapFactory.Options options = new BitmapFactory.Options();
        options.inSampleSize = sample(width, height, maxPx, coverWidth, coverHeight);
        Bitmap bitmap = BitmapFactory.decodeByteArray(bytes, 0, bytes.length, options);
        if (bitmap == null) return null;
        // Scaled from its power-of-two sample to the size it needs, where that is worth a second bitmap for a moment.
        int[] exact = CoverDecode.size(width, height, maxPx, coverWidth, coverHeight);
        if (exact != null) {
            int w = turned ? exact[1] : exact[0], h = turned ? exact[0] : exact[1];
            if (w < bitmap.getWidth() && h < bitmap.getHeight()
                    && (coverWidth > 0 || bitmap.getByteCount() - 4L * w * h >= SCALE_SAVES)) {
                Bitmap scaled = Bitmap.createScaledBitmap(bitmap, w, h, true);
                if (scaled != bitmap) bitmap.recycle();
                bitmap = scaled;
            }
        }
        android.graphics.Matrix upright = Picker.orientationMatrix(orientation);
        if (!upright.isIdentity()) {
            Bitmap shown = Bitmap.createBitmap(bitmap, 0, 0, bitmap.getWidth(), bitmap.getHeight(), upright, false);
            if (shown != bitmap) bitmap.recycle();
            bitmap = shown;
        }
        if (blurPx > 0) bitmap = Blur.blurred(bitmap, blurPx);
        return new Image(bitmap, width, height);
    }
}
