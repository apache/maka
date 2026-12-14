package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Color;
import android.os.Bundle;
import java.io.ByteArrayOutputStream;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;

/** Exercises the Java loader and real bitmap views against the Rust process budget on Android. */
public final class ImageBudgetRegression extends Instrumentation {
    private static native void setLimit(int bytes);
    private static native long used();
    private static native void cacheDrawing(int bytes);

    @Override public void onCreate(Bundle args) {
        super.onCreate(args);
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        try {
            result.putInt("decodedBitmapBytes", checkBudget());
            result.putString("stream", "ImageBudgetRegression: PASS");
            finish(Activity.RESULT_OK, result);
        } catch (Throwable error) {
            result.putString("stream", android.util.Log.getStackTraceString(error));
            finish(Activity.RESULT_CANCELED, result);
        }
    }

    private int checkBudget() throws Exception {
        Bitmap pixels = Bitmap.createBitmap(16, 16, Bitmap.Config.ARGB_8888);
        pixels.eraseColor(Color.RED);
        ByteArrayOutputStream encoded = new ByteArrayOutputStream();
        pixels.compress(Bitmap.CompressFormat.PNG, 100, encoded);
        byte[] png = encoded.toByteArray();
        Images loader = new Images(uri -> png);
        runOnMainSync(Native::trimCaches);
        setLimit(1 << 20);

        String a = "asset:/a.png", b = "asset:/b.png";
        Images.Image first = load(loader, a);
        int cost = ((Bitmap) first.content).getAllocationByteCount();
        require(used() == cost, "one decode should charge its allocation size");
        ImageBox[] views = new ImageBox[2];
        onUi(() -> {
            for (int i = 0; i < views.length; i++) {
                views[i] = new ImageBox(getTargetContext(), i + 1, null, null);
                views[i].layout(0, 0, 16, 16);
                views[i].setImage(first, 0);
            }
        });
        Images.Image second = load(loader, b);
        require(used() == 2L * cost, "two images, including one displayed twice");
        setLimit(cost);
        onUi(() -> {
            require(lookup(loader, a) == first, "displayed variant must remain a cache hit");
            require(lookup(loader, b) == null, "lowering the budget must evict the idle variant");
            views[0].setImage(null, 0);
            Native.trimCaches();
            require(lookup(loader, a) == first, "the second view still holds the variant");
            Bitmap rendered = Bitmap.createBitmap(16, 16, Bitmap.Config.ARGB_8888);
            views[1].draw(new Canvas(rendered));
            require(rendered.getPixel(8, 8) == Color.RED, "display survives clear");
            views[1].setImage(null, 0);
        });
        require(used() == cost, "idle image is reusable while it fits");
        Native.trimCaches();
        require(used() == 0, "clear releases the last idle bitmap");
        Images.Image reloaded = load(loader, b);
        require(reloaded != second, "evicted image decodes again");

        // At a zero limit, both sides of a cross-fade may temporarily exceed the budget.
        onUi(() -> views[0].setImage(reloaded, 0));
        setLimit(0);
        load(loader, a, views[0]);
        require(used() == 2L * cost, "both sides of the fade are leased");
        android.os.SystemClock.sleep(5);
        onUi(() -> views[0].draw(new Canvas(pixels)));
        require(used() == cost, "the old bitmap is released when the fade finishes");
        onUi(() -> views[0].setImage(null, 0));
        require(used() == 0, "oversize entry leaves with its last view");

        setLimit(2 * cost);
        Images.Image warm = load(loader, a);
        load(loader, b);
        onUi(() -> require(lookup(loader, a) == warm, "hit refreshes the older image"));
        cacheDrawing(cost);
        onUi(() -> {
            require(lookup(loader, a) == warm, "the recently used bitmap survives");
            require(lookup(loader, b) == null, "a Rust drawing evicts the oldest Android bitmap");
            Native.trimCaches();
        });
        require(used() == 0, "clear releases idle entries in both caches");

        checkCanvas(loader, a, cost);
        setLimit(2 * cost);
        checkPoster(loader, b, cost);
        setLimit(1 << 20);
        checkPixels(loader);
        checkPixelFrames();
        return cost;
    }

    /** A pixel buffer is copied into a bitmap at its own size, not decoded, and kept for the views that show it next. */
    private void checkPixels(Images loader) throws Exception {
        String uri = "data:image/png;nsh-key=00000000000000000000000000000001";
        loader.pixels = new Images.Pixels() {
            @Override
            public boolean size(long handle, String source, int[] size) {
                size[0] = 32;
                size[1] = 8;
                return source.equals(uri);
            }

            @Override
            public boolean fill(long handle, String source, Bitmap bitmap, int sample) {
                if (sample != 1 || bitmap.getWidth() != 32 || bitmap.getHeight() != 8) return false;
                bitmap.eraseColor(Color.BLUE);
                return true;
            }
        };
        Images.Image copied = load(loader, uri, null, 16, true);
        require(copied.width == 32 && copied.height == 8, "a pixel buffer keeps its size");
        require(((Bitmap) copied.content).getPixel(31, 7) == Color.BLUE, "the bitmap holds the buffer's pixels");
        require(used() == ((Bitmap) copied.content).getAllocationByteCount(), "a pixel buffer's bitmap is cached");
        onUi(() -> {
            Images.Callback unused = (image, error) -> {};
            require(loader.request(uri, 64, 0, 0, 0, true, unused) == copied, "every view size shares the bitmap");
            Native.trimCaches();
        });
        require(used() == 0, "clear releases the idle pixel buffer bitmap");
        require(Images.pixelSample(4096, 4096) == 1, "a buffer a bitmap can hold is kept whole");
        require(Images.pixelSample(10000, 10) == 2, "a side past the largest bitmap halves");
        require(Images.pixelSample(5000, 5000) == 2, "a buffer past the largest bitmap halves");
    }

    /**
     * A pixel buffer replacing a shown one, a stream's next frame, keeps the shown frame until the next is copied and
     * then shows it at once: clearing the view and fading each frame in showed nothing at a stream's frame rate.
     */
    private void checkPixelFrames() throws Exception {
        String a = "data:image/png;nsh-key=00000000000000000000000000000002";
        String b = "data:image/png;nsh-key=00000000000000000000000000000003";
        CountDownLatch copyB = new CountDownLatch(1);
        int id = 9;
        AtomicReference<NshView> host = new AtomicReference<>();
        AtomicReference<ImageBox> view = new AtomicReference<>();
        onUi(() -> {
            NshView h = new NshView(getTargetContext());
            host.set(h);
            h.mounter().images.pixels = new Images.Pixels() {
                @Override
                public boolean size(long handle, String source, int[] size) {
                    size[0] = 8;
                    size[1] = 8;
                    return source.equals(a) || source.equals(b);
                }

                @Override
                public boolean fill(long handle, String source, Bitmap bitmap, int sample) {
                    if (source.equals(b)) {
                        try {
                            if (!copyB.await(10, TimeUnit.SECONDS)) return false;
                        } catch (InterruptedException e) {
                            return false;
                        }
                    }
                    bitmap.eraseColor(source.equals(a) ? Color.RED : Color.BLUE);
                    return true;
                }
            };
            // CREATE an image, then IMAGE: the pixel buffer at objects[0], the default fade.
            h.mounter().apply(words(0, id, 2), new Object[0], 0);
            h.mounter().apply(pixelImage(id), new Object[]{a}, 0);
            view.set((ImageBox) h.mounter().views.get(id));
        });
        try {
            ImageBox image = view.get();
            require(waitFor(() -> image.imageSettled), "the first frame is copied");
            android.os.SystemClock.sleep(400); // The first frame fades in.
            onUi(() -> {
                require(pixel(image) == Color.RED, "the first frame shows");
                host.get().mounter().apply(pixelImage(id), new Object[]{b}, 0);
                require(pixel(image) == Color.RED, "the shown frame stays until the next is copied");
            });
            copyB.countDown();
            AtomicReference<Integer> next = new AtomicReference<>();
            require(waitFor(() -> {
                if (!image.imageSettled) return false;
                next.set(pixel(image));
                return true;
            }), "the next frame is copied");
            require(next.get() == Color.BLUE, "the next frame replaces the shown one without a fade");
        } finally {
            copyB.countDown();
            onUi(() -> {
                host.get().destroy();
                Native.trimCaches();
            });
        }
    }

    /** IMAGE {@code id}: the pixel buffer at objects[0], cover, no placeholder, blur 0, the default fade. */
    private static byte[] pixelImage(int id) {
        return words(8, id, 0, 0, -1, 0, Float.floatToIntBits(-1), 0, 0, 0, 0, 1);
    }

    /** The colour {@code image} draws at its centre, laid out at 8 × 8. */
    private static int pixel(ImageBox image) {
        image.layout(0, 0, 8, 8);
        Bitmap out = Bitmap.createBitmap(8, 8, Bitmap.Config.ARGB_8888);
        image.draw(new Canvas(out));
        return out.getPixel(4, 4);
    }

    /** Whether {@code condition}, checked on the UI thread, holds within 10 seconds. */
    private boolean waitFor(java.util.function.BooleanSupplier condition) {
        long end = android.os.SystemClock.uptimeMillis() + 10_000;
        boolean[] met = new boolean[1];
        while (android.os.SystemClock.uptimeMillis() < end) {
            onUi(() -> met[0] = condition.getAsBoolean());
            if (met[0]) return true;
            android.os.SystemClock.sleep(5);
        }
        return false;
    }

    private static byte[] words(int... words) {
        ByteBuffer buffer = ByteBuffer.allocate(4 * words.length).order(ByteOrder.LITTLE_ENDIAN);
        for (int word : words) buffer.putInt(word);
        return buffer.array();
    }

    private void checkCanvas(Images loader, String uri, int cost) throws Exception {
        // Canvases ask for the natural size (0), separately from a view's sized variant.
        load(loader, uri, null, 0);
        load(loader, uri);
        require(used() == 2L * cost, "decode sizes have separate entries");
        onUi(() -> {
            NshView host = new NshView(getTargetContext());
            try {
                Mounter mounter = host.mounter();
                int canvas = 7;
                // CREATE a canvas, then CANVAS with one DrawImage (source at objects[0]).
                mounter.apply(words(0, canvas, 14, 28, canvas, 11, 42, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0),
                        new Object[]{uri}, 0);
                setLimit(0);
                require(used() == cost, "canvas holds only its natural-size variant");
                mounter.apply(words(3, canvas), new Object[0], 0); // DELETE
                require(used() == 0, "deleting the canvas releases the bitmap");
            } finally {
                host.destroy();
            }
        });
    }

    private void checkPoster(Images loader, String uri, int cost) throws Exception {
        // The variant the poster asks for: a covering poster decodes for its 16 × 16 view's shape.
        load(loader, uri, null, 16, 16, false);
        onUi(() -> {
            NshView host = new NshView(getTargetContext());
            try {
                VideoBox video = new VideoBox(getTargetContext(), host.mounter(), host, 1);
                video.layout(0, 0, 16, 16);
                video.configure(null, uri, true, true, 0, 1, false, 0, false, 0, 0);
                setLimit(0);
                require(used() == cost, "a video poster holds its bitmap");
                video.configure(null, null, true, true, 0, 1, false, 0, false, 0, 0);
                require(used() == 0, "removing the poster releases its bitmap");
                video.destroy();
            } finally {
                host.destroy();
            }
        });
    }

    private static Images.Image lookup(Images loader, String uri) {
        Images.Callback unused = (image, error) -> {};
        Images.Image hit = loader.request(uri, 16, 0, unused);
        if (hit == null) loader.cancel(uri, 16, 0, unused);
        return hit;
    }

    private Images.Image load(Images loader, String uri) throws Exception {
        return load(loader, uri, null);
    }

    private Images.Image load(Images loader, String uri, ImageBox view) throws Exception {
        return load(loader, uri, view, 16);
    }

    private Images.Image load(Images loader, String uri, ImageBox view, int maxPx) throws Exception {
        return load(loader, uri, view, maxPx, false);
    }

    private Images.Image load(Images loader, String uri, ImageBox view, int maxPx, boolean pixels) throws Exception {
        return load(loader, uri, view, maxPx, 0, pixels);
    }

    /** As {@link #load(Images, String, ImageBox, int, boolean)}, for a square view {@code cover} pixels it covers. */
    private Images.Image load(Images loader, String uri, ImageBox view, int maxPx, int cover, boolean pixels)
            throws Exception {
        CountDownLatch done = new CountDownLatch(1);
        AtomicReference<Images.Image> result = new AtomicReference<>();
        AtomicReference<String> failure = new AtomicReference<>();
        onUi(() -> {
            Images.Callback cb = (image, error) -> {
                if (view != null && image != null) view.setImage(image, 1);
                result.set(image);
                failure.set(error);
                done.countDown();
            };
            Images.Image hit = loader.request(uri, maxPx, cover, cover, 0, pixels, cb);
            if (hit != null) cb.done(hit, null);
        });
        require(done.await(10, TimeUnit.SECONDS), "decode timed out");
        onUi(() -> {}); // finish() has released its temporary delivery lease.
        require(result.get() != null, "decode failed: " + failure.get());
        return result.get();
    }

    private void onUi(Runnable action) {
        AtomicReference<Throwable> failure = new AtomicReference<>();
        runOnMainSync(() -> {
            try { action.run(); } catch (Throwable error) { failure.set(error); }
        });
        if (failure.get() != null) throw new AssertionError(failure.get());
    }

    private static void require(boolean condition, String message) {
        if (!condition) throw new AssertionError(message + " (used " + used() + " bytes)");
    }
}
