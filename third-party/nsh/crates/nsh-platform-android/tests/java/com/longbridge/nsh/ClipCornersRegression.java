package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.Path;
import android.graphics.Rect;
import android.graphics.Region;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.view.PixelCopy;
import android.view.View;
import android.view.ViewGroup;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;

/**
 * A view that clips its content ({@code overflow: hidden}) clips it to the corners a transition of {@code borderRadius}
 * shows. Before the fix its background's corners moved, and its content was cut to the corners at the end of the
 * transition from its first frame, the delay before it included.
 *
 * <pre>
 * python3 crates/nsh-platform-android/tests/clip-corners/run.py
 * </pre>
 */
public final class ClipCornersRegression extends Instrumentation {
    private static final int VIEW_STYLE = 5, SHAPE = 16;
    private static final int DELAY = 1000, DURATION = 3000;
    /** The views (dp): their side, where they are down the screen, and the corners they go to. */
    private static final int SIDE = 100, GAP = 10, RADIUS = 50;
    /** What tells the views apart; each is filled by a red child. */
    private static final String[] VIEWS = {"a box", "a box with a shadow", "continuous corners", "uneven corners", "a scroll view",
            "continuous corners with a shadow", "continuous corners over many draws"};
    private static final int SHADOW = 1, CONTINUOUS = 2, UNEVEN = 3, SCROLL = 4, CONTINUOUS_SHADOW = 5, CONTINUOUS_MANY = 6;
    /** The children of {@link #CONTINUOUS_MANY}. */
    private static final int MANY = 20;
    /** Px the clip on screen may be off along the corner's diagonal: a frame or two of the move, and its soft edge. */
    private static final int OFF = 3;
    private HostActivity host;
    private Handler copies;

    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        try {
            HandlerThread thread = new HandlerThread("copies");
            thread.start();
            copies = new Handler(thread.getLooper());
            Intent intent = new Intent(getTargetContext(), HostActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            host = (HostActivity) startActivitySync(intent);
            waitForIdleSync();
            onMain(() -> styles(0, false));
            Thread.sleep(500);
            StringBuilder failures = new StringBuilder();
            moves(1, failures);
            moves(0, failures);
            require(failures.length() == 0, failures.toString());
            result.putString("stream", "ClipCornersRegression: PASS (" + String.join(", ", VIEWS) + ")\n");
        } catch (Throwable error) {
            result.putString("stream", "ClipCornersRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (host != null) onMain(host::finish);
        }
        finish(status, result);
    }

    /** From square to round corners or back: checked in the delay, twice on the way, and at the end. */
    private void moves(int to, StringBuilder failures) throws Exception {
        onMain(() -> styles(to, true));
        int[] at = {DELAY / 2, DELAY + DURATION / 3, DELAY + 2 * DURATION / 3, DELAY + DURATION + 500};
        String[] when = {"in the delay", "a third of the way", "two thirds of the way", "at the end"};
        long start = android.os.SystemClock.uptimeMillis();
        for (int i = 0; i < at.length; i++) {
            Thread.sleep(Math.max(0, start + at[i] - android.os.SystemClock.uptimeMillis()));
            int[] corners = new int[VIEWS.length];
            // Plain round while they move, which is what keeps these frames cheap, and exact whenever they rest.
            boolean rests = i == 0 || i == 3;
            onMain(() -> {
                for (int k : new int[] {CONTINUOUS, CONTINUOUS_SHADOW, CONTINUOUS_MANY}) {
                    Box box = (Box) host.views[k];
                    Box clipping = k == CONTINUOUS_SHADOW ? (Box) box.getChildAt(0) : box; // its content wrapper
                    require(clipping.decor.clipsContinuous() == rests && clipping.getClipToOutline() != rests,
                            VIEWS[k] + ", " + (rests ? "at rest" : "moving") + ": clips to " + (rests ? "plain" : "continuous") + " corners");
                }
            });
            Bitmap shown = screen(corners);
            for (int k = 0; k < VIEWS.length; k++) {
                int cut = cut(shown, k);
                if (Math.abs(cut - corners[k]) > OFF) {
                    failures.append('\n').append(VIEWS[k]).append(to == 1 ? ", to round, " : ", to square, ").append(when[i])
                            .append(": its content is cut ").append(cut).append(" px into the corner, its shape ").append(corners[k]);
                }
            }
            // The check itself: the corners are where the transition has them.
            int full = (int) (RADIUS * density() * 0.29f);
            float part = i == 0 ? 1 - to : i == 3 ? to : to == 1 ? i / 3f : 1 - i / 3f;
            require(Math.abs(corners[0] - full * part) <= OFF + 2, when[i] + ": the shape is cut " + corners[0] + " px of " + full);
        }
    }

    /** What is on screen, and into {@code corners} how far each view's shape is cut at that moment. */
    private Bitmap screen(int[] corners) throws Exception {
        View root = host.owner;
        Bitmap[] shown = new Bitmap[1];
        CountDownLatch done = new CountDownLatch(1);
        AtomicReference<Integer> copied = new AtomicReference<>();
        onMain(() -> {
            shown[0] = Bitmap.createBitmap(root.getWidth(), root.getHeight(), Bitmap.Config.ARGB_8888);
            int[] at = new int[2];
            root.getLocationInWindow(at);
            for (int k = 0; k < VIEWS.length; k++) corners[k] = shape(host.views[k]);
            PixelCopy.request(host.getWindow(), new Rect(at[0], at[1], at[0] + root.getWidth(), at[1] + root.getHeight()), shown[0], code -> {
                copied.set(code);
                done.countDown();
            }, copies);
        });
        require(done.await(5, TimeUnit.SECONDS) && copied.get() == PixelCopy.SUCCESS, "no copy of the screen (" + copied.get() + ")");
        return shown[0];
    }

    /** How far down the diagonal from its top left corner (px) the shape of {@code v} starts. */
    private static int shape(View v) {
        Rect bounds = new Rect(0, 0, v.getWidth(), v.getHeight());
        Region region = new Region();
        region.setPath(Decor.of(v).shape(bounds, 0, new Path()), new Region(bounds));
        int i = 0;
        while (i < v.getWidth() / 2 && !region.contains(i, i)) i++;
        return i;
    }

    /** How far down that diagonal the content (red) of view {@code k} starts on screen. */
    private int cut(Bitmap shown, int k) {
        View v = host.views[k];
        int i = 0;
        while (i < v.getWidth() / 2) {
            int c = shown.getPixel(v.getLeft() + i, v.getTop() + i);
            if ((c >> 16 & 0xff) > 128 && (c >> 8 & 0xff) < 128) break;
            i++;
        }
        return i;
    }

    private float density() {
        return host.owner.mounter().density;
    }

    /** Every view square ({@code round} 0) or round (1). */
    private void styles(int round, boolean moving) {
        for (int k = 0; k < VIEWS.length; k++) style(k, round * RADIUS, moving);
    }

    /** {@code VIEW_STYLE} (`encode.rs`) of view {@code k}. */
    private void style(int k, float radius, boolean moving) {
        ByteBuffer b = ByteBuffer.allocate(4096).order(ByteOrder.LITTLE_ENDIAN);
        b.putInt(VIEW_STYLE).putInt(k + 1).putInt(0xffffffff);
        for (int i = 0; i < 4; i++) b.putFloat(k == UNEVEN && i % 2 == 1 ? 0 : radius);
        b.putInt(k == CONTINUOUS || k == CONTINUOUS_SHADOW || k == CONTINUOUS_MANY ? 1 : 0);
        for (int i = 0; i < 8; i++) b.putInt(0); // border widths and colors
        b.putInt(0).putFloat(1).putInt(1); // border style, opacity, overflow: hidden
        b.putFloat(0).putFloat(0).putFloat(1).putFloat(1);
        for (int i = 0; i < 5; i++) b.putFloat(0); // rotations, perspective, skew
        b.putInt(0).putInt(0).putFloat(0);
        b.putInt(1).putFloat(0.5f).putInt(1).putFloat(0.5f).putInt(0).putInt(0); // origin, backface, clip path
        boolean shadow = k == SHADOW || k == CONTINUOUS_SHADOW;
        b.putInt(shadow ? 1 : 0);
        if (shadow) b.putFloat(0).putFloat(1).putFloat(2).putFloat(0).putInt(0x40000000).putInt(0);
        b.putInt(0).putInt(0).putInt(0); // gradients, masks, clipped text
        for (int i = 0; i < 2 * 27; i++) b.putInt(0); // filters, backdrop
        b.putInt(0).putFloat(0).putInt(0).putInt(0).putFloat(0).putInt(0).putInt(0); // blend, outline, hidden, cursor
        b.putInt(moving ? SHAPE : 0).putFloat(DURATION).putFloat(moving ? DELAY : 0).putInt(0);
        b.putFloat(0).putFloat(0).putFloat(1).putFloat(1);
        b.putInt(0).putFloat(0).putFloat(0).putFloat(0).putFloat(0).putFloat(1).putFloat(1).putInt(1).putFloat(0); // keyframes
        b.putInt(0).putInt(0).putInt(0).putInt(0); // glass
        byte[] words = new byte[b.position()];
        b.flip();
        b.get(words);
        host.owner.mounter().apply(words, new Object[0], 0);
    }

    private void onMain(Runnable action) {
        AtomicReference<Throwable> failure = new AtomicReference<>();
        runOnMainSync(() -> { try { action.run(); } catch (Throwable error) { failure.set(error); } });
        if (failure.get() != null) throw new AssertionError(failure.get());
    }

    private static void require(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    /** A host view with no engine: the test sends the styles the core would. */
    public static final class HostActivity extends Activity {
        NshView owner;
        final View[] views = new View[VIEWS.length];

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            owner = new NshView(this);
            owner.destroy();
            setContentView(owner);
            owner.setBackgroundColor(0xffffffff);
            Mounter m = owner.mounter();
            for (int k = 0; k < VIEWS.length; k++) {
                int id = k + 1;
                View v = k == SCROLL ? new ScrollBox(this, m, id) : new Box(this, m, id);
                place(v, GAP + k / 6 * (SIDE + GAP), GAP + k % 6 * (SIDE + GAP), m.density);
                m.root.addView(v);
                m.views.put(id, v);
                views[k] = v;
                for (int i = 0; i < (k == CONTINUOUS_MANY ? MANY : 1); i++) {
                    Box red = new Box(this, m, 100 * (i + 1) + id);
                    place(red, 0, 0, m.density);
                    red.decor.fill = 0xffff0000;
                    ((ViewGroup) (k == SCROLL ? ((ScrollBox) v).content : v)).addView(red);
                }
            }
        }

        private static void place(View v, int x, int y, float density) {
            Box.Frame f = Box.frame(v);
            f.left = Math.round(x * density);
            f.top = Math.round(y * density);
            f.right = f.left + Math.round(SIDE * density);
            f.bottom = f.top + Math.round(SIDE * density);
        }

        @Override protected void onDestroy() {
            if (owner != null) owner.destroy();
            super.onDestroy();
        }
    }
}
