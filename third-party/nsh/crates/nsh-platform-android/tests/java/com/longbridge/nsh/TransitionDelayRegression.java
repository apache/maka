package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Bundle;
import android.view.ViewTreeObserver;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;

/**
 * A style transition with a {@code transitionDelay} shows the old look until the delay is over. Before the fix only the
 * colors and the clip path did: the opacity, transform, corners and border widths jumped to where they go, stayed there
 * through the delay, and jumped back to set off.
 *
 * <pre>
 * python3 crates/nsh-platform-android/tests/transition-delay/run.py
 * </pre>
 */
public final class TransitionDelayRegression extends Instrumentation {
    private static final int VIEW_STYLE = 5, BOX = 10;
    /** `TransitionProps`: all of them. */
    private static final int ALL = 1 | 2 | 4 | 16 | 32;
    private static final int DELAY = 300, DURATION = 300;
    private HostActivity host;

    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        try {
            Intent intent = new Intent(getTargetContext(), HostActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            host = (HostActivity) startActivitySync(intent);
            waitForIdleSync();
            onMain(() -> style(0, false, 0));
            holds(1);
            holds(0);
            turnedBack();
            chosen();
            result.putString("stream", "TransitionDelayRegression: PASS (there and back, turned back on its way, one property)\n");
        } catch (Throwable error) {
            result.putString("stream", "TransitionDelayRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (host != null) onMain(host::finish);
        }
        finish(status, result);
    }

    /** From one look to the other: still through the delay, then straight there. */
    private void holds(int to) throws Exception {
        List<float[]> film = film(DELAY + DURATION + 200, () -> style(to, true, ALL));
        int still = 0;
        for (int i = 0; i < film.size(); i++) {
            float[] look = film.get(i);
            for (int k = 1; k < look.length; k++) {
                require(look[0] >= DELAY - 20 || Math.abs(look[k] - (1 - to)) < 0.01f, "the old look holds through the delay: " + text(film));
                float before = i == 0 ? 1 - to : film.get(i - 1)[k];
                require(to == 1 ? look[k] >= before - 0.01f : look[k] <= before + 0.01f, "it only goes there: " + text(film));
            }
            if (look[0] < DELAY - 20) still++;
        }
        require(still >= 5, "frames were drawn during the delay: " + text(film));
        for (int k = 1; k < 5; k++) require(Math.abs(film.get(film.size() - 1)[k] - to) < 0.01f, "it arrives: " + text(film));
    }

    /** Turned back on its way: it waits out the delay where it was. */
    private void turnedBack() throws Exception {
        onMain(() -> style(1, true, ALL));
        Thread.sleep(DELAY + DURATION / 2);
        float[][] at = new float[1][];
        List<float[]> film = film(DELAY / 2, () -> {
            at[0] = look(0);
            style(0, true, ALL);
        });
        require(at[0][1] > 0.05f && at[0][1] < 0.95f, "it was on its way (" + at[0][1] + ")");
        for (float[] look : film) {
            for (int k = 1; k < look.length; k++) require(Math.abs(look[k] - at[0][k]) < 0.02f, "it waits where it was, " + text(List.of(at[0])) + ": " + text(film));
        }
        Thread.sleep(DELAY + DURATION);
    }

    /** With only the opacity in the transition, the rest is where it goes at once, as in CSS. */
    private void chosen() {
        onMain(() -> {
            style(1, true, 2);
            float[] look = look(0);
            require(Math.abs(look[1]) < 0.01f, "the opacity waits (" + look[1] + ")");
            for (int k = 2; k < look.length; k++) require(Math.abs(look[k] - 1) < 0.01f, "the rest is there (" + k + ": " + look[k] + ")");
        });
    }

    /** The look at each frame of {@code ms} after {@code action}: when (ms), then how far each part is (0 to 1). */
    private List<float[]> film(int ms, Runnable action) throws Exception {
        List<float[]> film = new ArrayList<>();
        CountDownLatch done = new CountDownLatch(1);
        onMain(() -> {
            action.run();
            long start = android.view.animation.AnimationUtils.currentAnimationTimeMillis();
            ViewTreeObserver.OnPreDrawListener listener = new ViewTreeObserver.OnPreDrawListener() {
                @Override public boolean onPreDraw() {
                    long at = android.view.animation.AnimationUtils.currentAnimationTimeMillis() - start;
                    film.add(look(at));
                    if (at < ms) {
                        host.owner.postInvalidateOnAnimation();
                    } else {
                        host.owner.getViewTreeObserver().removeOnPreDrawListener(this);
                        done.countDown();
                    }
                    return true;
                }
            };
            host.owner.getViewTreeObserver().addOnPreDrawListener(listener);
            host.owner.invalidate();
        });
        require(done.await(5, TimeUnit.SECONDS), "no frames");
        return film;
    }

    /** {@code at}, then the opacity, translation, corners and fill, each as 0 (the first look) to 1. */
    private float[] look(float at) {
        Box box = host.box;
        Decor decor = Decor.of(box);
        float density = host.owner.mounter().density;
        return new float[] {at, (1 - box.getAlpha()) / 0.8f, box.getTranslationX() / (100 * density), decor.radii[0] / (20 * density),
                (decor.fill & 0xff) / 255f};
    }

    private static String text(List<float[]> film) {
        StringBuilder s = new StringBuilder();
        for (float[] look : film) s.append(java.util.Arrays.toString(look)).append(' ');
        return s.toString();
    }

    /** {@code VIEW_STYLE} (`encode.rs`): look 0 (opaque, in place, square, black) or 1 (faded, moved, round, blue). */
    private void style(int look, boolean delayed, int props) {
        ByteBuffer b = ByteBuffer.allocate(4096).order(ByteOrder.LITTLE_ENDIAN);
        b.putInt(VIEW_STYLE).putInt(BOX).putInt(look == 1 ? 0xff0000ff : 0xff000000);
        for (int i = 0; i < 4; i++) b.putFloat(20 * look);
        b.putInt(0);
        for (int i = 0; i < 8; i++) b.putInt(0); // border widths and colors
        b.putInt(0).putFloat(1 - 0.8f * look).putInt(0);
        b.putFloat(100 * look).putFloat(0).putFloat(1).putFloat(1);
        for (int i = 0; i < 5; i++) b.putFloat(0); // rotations, perspective, skew
        b.putInt(0).putInt(0).putFloat(0);
        b.putInt(1).putFloat(0.5f).putInt(1).putFloat(0.5f).putInt(0).putInt(0); // origin, backface, clip path
        b.putInt(0).putInt(0).putInt(0).putInt(0); // shadows, gradients, masks, clipped text
        for (int i = 0; i < 2 * 27; i++) b.putInt(0); // filters, backdrop
        b.putInt(0).putFloat(0).putInt(0).putInt(0).putFloat(0).putInt(0).putInt(0); // blend, outline, hidden, cursor
        b.putInt(props).putFloat(DURATION).putFloat(delayed ? DELAY : 0).putInt(0);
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
        Box box;

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            owner = new NshView(this);
            owner.destroy();
            setContentView(owner);
            Mounter m = owner.mounter();
            box = new Box(this, m, BOX);
            Box.Frame f = Box.frame(box);
            f.right = f.bottom = 200;
            m.root.addView(box);
            m.views.put(BOX, box);
        }

        @Override protected void onDestroy() {
            if (owner != null) owner.destroy();
            super.onDestroy();
        }
    }
}
