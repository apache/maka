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
        Images.Image first = load(loader, a, true);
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
        Images.Image second = load(loader, b, true);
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
        Images.Image reloaded = load(loader, b, true);
        require(reloaded != second, "evicted image decodes again");

        // At a zero limit, both sides of a cross-fade may temporarily exceed the budget.
        onUi(() -> views[0].setImage(reloaded, 0));
        setLimit(0);
        load(loader, a, true, views[0]);
        require(used() == 2L * cost, "both sides of the fade are leased");
        android.os.SystemClock.sleep(5);
        onUi(() -> views[0].draw(new Canvas(pixels)));
        require(used() == cost, "the old bitmap is released when the fade finishes");
        onUi(() -> views[0].setImage(null, 0));
        require(used() == 0, "oversize entry leaves with its last view");

        setLimit(2 * cost);
        Images.Image warm = load(loader, a, true);
        load(loader, b, true);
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
        load(loader, a, false);
        require(used() == 0, "a transient request does not populate the reusable cache");
        return cost;
    }

    private static byte[] words(int... words) {
        ByteBuffer buffer = ByteBuffer.allocate(4 * words.length).order(ByteOrder.LITTLE_ENDIAN);
        for (int word : words) buffer.putInt(word);
        return buffer.array();
    }

    private void checkCanvas(Images loader, String uri, int cost) throws Exception {
        // Canvases ask for the natural size (0), separately from a view's sized variant.
        load(loader, uri, true, null, 0);
        load(loader, uri, true);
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
        load(loader, uri, true);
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

    private Images.Image load(Images loader, String uri, boolean cacheable) throws Exception {
        return load(loader, uri, cacheable, null);
    }

    private Images.Image load(Images loader, String uri, boolean cacheable, ImageBox view) throws Exception {
        return load(loader, uri, cacheable, view, 16);
    }

    private Images.Image load(Images loader, String uri, boolean cacheable, ImageBox view, int maxPx) throws Exception {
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
            Images.Image hit = loader.request(uri, maxPx, 0, cacheable, cb);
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
