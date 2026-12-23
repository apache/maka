package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.os.Bundle;
import android.os.SystemClock;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewTreeObserver;
import android.widget.FrameLayout;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.BooleanSupplier;

/**
 * A `backdropFilter` in a modal blurs the app under the modal's dialog window, which is a window of its own: its
 * tree holds nothing of the app. The app's stripes show sharp through the panel's translucent fill until the
 * backdrop blurs them; a change in the app then shows in the blur, and an idle app draws the dialog no more.
 */
public final class DialogBackdropRegression extends Instrumentation {
    private static final int MODAL = 9201, PANEL = 9202;
    /** `ModalHost.animation`. */
    private static final int ANIMATION_NONE = 2;

    private HostActivity host;

    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        ModalHost[] modal = new ModalHost[1];
        Box[] panel = new Box[1];
        try {
            Intent intent = new Intent(getTargetContext(), HostActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            host = (HostActivity) startActivitySync(intent);
            await(() -> host.page.getWidth() > 0, "the app's view never laid out");

            onMain(() -> {
                Mounter mounter = host.owner.mounter();
                modal[0] = new ModalHost(host, mounter, MODAL);
                modal[0].animation = ANIMATION_NONE;
                modal[0].setStatusBarTranslucent(true);
                panel[0] = new Box(host, mounter, PANEL);
                panel[0].decor.fill = Color.argb(120, 255, 255, 255);
                modal[0].root.addView(panel[0]);
                modal[0].show();
            });
            View window = modal[0].window();
            require(window != null, "the modal's window did not show");
            await(() -> window.getWidth() > 0, "the modal's window never laid out");
            onMain(() -> {
                Box.Frame root = Box.frame(modal[0].root);
                root.right = window.getWidth();
                root.bottom = window.getHeight();
                Box.Frame frame = Box.frame(panel[0]);
                frame.left = Math.round(24 * host.density);
                frame.right = window.getWidth() - frame.left;
                frame.top = Math.round(160 * host.density);
                frame.bottom = frame.top + Math.round(120 * host.density);
                modal[0].root.requestLayout();
                Box.place(panel[0]);
            });
            afterFrame(window);
            require(contrast(panel[0]) > 15, "the app's stripes must show through the panel's fill");

            onMain(() -> panel[0].decor.setBlur(panel[0], 20 * host.density));
            awaitPixels(() -> contrast(panel[0]) < 8, window,
                    "the panel's backdrop must blur the app under the modal's window");

            // A change in the app's window draws the dialog's blur again.
            onMain(() -> {
                for (Box stripe : host.stripes) {
                    stripe.decor.fill = Color.rgb(220, 20, 20);
                    stripe.invalidate();
                }
            });
            awaitPixels(() -> reddish(panel[0]), window, "the blur must follow a change in the app under the modal");

            // Nothing changes: the dialog's window draws no more frames.
            AtomicInteger frames = new AtomicInteger();
            ViewTreeObserver.OnPreDrawListener counter = () -> {
                frames.incrementAndGet();
                return true;
            };
            afterFrame(window);
            onMain(() -> window.getViewTreeObserver().addOnPreDrawListener(counter));
            Thread.sleep(1000);
            onMain(() -> window.getViewTreeObserver().removeOnPreDrawListener(counter));
            require(frames.get() <= 2, "an idle app under the modal drew the dialog " + frames.get() + " times");

            result.putString("stream", "DialogBackdropRegression: PASS (blur under the dialog, follows the app, idle)\n");
        } catch (Throwable error) {
            result.putString("stream", "DialogBackdropRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (modal[0] != null) {
                onMain(() -> {
                    if (panel[0] != null) panel[0].decor.setBlur(panel[0], 0);
                    modal[0].dismiss();
                });
            }
            if (host != null) onMain(host::finish);
        }
        finish(status, result);
    }

    /** The spread of the red channel across the panel's middle row: the sharp stripes, or their blur. */
    private double contrast(View panel) {
        int[] at = new int[2];
        onMain(() -> panel.getLocationOnScreen(at));
        Bitmap image = getUiAutomation().takeScreenshot();
        require(image != null, "OS screenshot unavailable");
        try {
            double sum = 0, squares = 0;
            int count = 0;
            int y = at[1] + panel.getHeight() / 2;
            for (int x = panel.getWidth() / 8; x < panel.getWidth() * 7 / 8; x++) {
                int red = Color.red(image.getPixel(at[0] + x, y));
                sum += red;
                squares += red * red;
                count++;
            }
            return Math.sqrt(squares / count - Math.pow(sum / count, 2));
        } finally {
            image.recycle();
        }
    }

    /** Whether the panel's middle shows the red stripes' blur (red well above green). */
    private boolean reddish(View panel) {
        int[] at = new int[2];
        onMain(() -> panel.getLocationOnScreen(at));
        Bitmap image = getUiAutomation().takeScreenshot();
        require(image != null, "OS screenshot unavailable");
        try {
            int pixel = image.getPixel(at[0] + panel.getWidth() / 2, at[1] + panel.getHeight() / 2);
            return Color.red(pixel) - Color.green(pixel) > 30;
        } finally {
            image.recycle();
        }
    }

    private void awaitPixels(BooleanSupplier condition, View window, String message) throws Exception {
        long deadline = SystemClock.uptimeMillis() + 5000;
        do {
            afterFrame(window);
            if (condition.getAsBoolean()) return;
        } while (SystemClock.uptimeMillis() < deadline);
        throw new AssertionError(message);
    }

    private void afterFrame(View window) throws Exception {
        CountDownLatch frame = new CountDownLatch(1);
        onMain(() -> window.postOnAnimation(() -> window.postOnAnimation(frame::countDown)));
        require(frame.await(5, TimeUnit.SECONDS), "window did not produce a frame");
        waitForIdleSync();
    }

    private void await(BooleanSupplier condition, String message) throws Exception {
        long deadline = SystemClock.uptimeMillis() + 5000;
        AtomicBoolean done = new AtomicBoolean();
        do {
            onMain(() -> done.set(condition.getAsBoolean()));
            if (done.get()) return;
            Thread.sleep(20);
        } while (SystemClock.uptimeMillis() < deadline);
        throw new AssertionError(message);
    }

    private void onMain(Runnable action) {
        AtomicReference<Throwable> failure = new AtomicReference<>();
        runOnMainSync(() -> {
            try { action.run(); }
            catch (Throwable error) { failure.set(error); }
        });
        if (failure.get() != null) throw new AssertionError(failure.get());
    }

    private static void require(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    /** The app's view: an opaque page of black stripes, each a box, as an app's content is. */
    public static final class HostActivity extends Activity {
        NshView owner;
        Box page;
        final java.util.ArrayList<Box> stripes = new java.util.ArrayList<>();
        float density;

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            density = getResources().getDisplayMetrics().density;
            owner = new NshView(this);
            page = new Box(this, owner.mounter(), 9001);
            page.decor.fill = Color.WHITE;
            owner.addView(page, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.MATCH_PARENT));
            for (int i = 0; i < 64; i++) {
                Box stripe = new Box(this, owner.mounter(), 9100 + i);
                stripe.decor.fill = Color.BLACK;
                page.addView(stripe);
                stripes.add(stripe);
            }
            page.addOnLayoutChangeListener((v, l, t, r, b, ol, ot, or, ob) -> {
                int width = Math.round(12 * density);
                for (int i = 0; i < stripes.size(); i++) {
                    Box.Frame frame = Box.frame(stripes.get(i));
                    frame.left = i * 2 * width;
                    frame.right = frame.left + width;
                    frame.bottom = b - t;
                    Box.place(stripes.get(i));
                }
            });
            setContentView(owner);
        }

        @Override protected void onDestroy() {
            if (owner != null) owner.destroy();
            super.onDestroy();
        }
    }
}
