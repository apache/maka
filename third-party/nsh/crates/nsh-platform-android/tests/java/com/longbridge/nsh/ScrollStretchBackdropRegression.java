package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.os.Bundle;
import android.os.SystemClock;
import android.view.MotionEvent;
import android.widget.FrameLayout;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;

/**
 * A blurred overlay over a scroll view records the scroll view into a picture
 * before each frame (`Backdrop`). Android 12's stretch ends itself when it is
 * drawn there, so a drag held past the top snapped back on every frame (#7323).
 * Holding the drag must keep the rows stretched, and the overlay blurred.
 */
public final class ScrollStretchBackdropRegression extends Instrumentation {
    /** How much further apart than at rest the rows must be while the drag is held (0.01 = 1%). */
    private static final double STRETCH = 0.005;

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
            // The window's enter animation fades it in: wait until the rows show at full contrast.
            List<Integer> rest;
            long deadline = SystemClock.uptimeMillis() + 5000;
            do {
                afterFrame();
                rest = edges();
            } while (rest.size() <= 10 && SystemClock.uptimeMillis() < deadline);
            require(rest.size() > 10, "rows not drawn: " + rest);
            double sharp = contrast();
            require(sharp < 12, "the overlay must blur the rows under it: " + sharp);

            // Drag down from the upper third and hold: the scroll view is at its top, so the drag pulls its stretch.
            int[] at = new int[2];
            onMain(() -> host.scroll.getLocationOnScreen(at));
            float x = at[0] + host.scroll.getWidth() / 2f;
            float y = at[1] + host.scroll.getHeight() / 3f;
            float step = 6 * host.density;
            long down = SystemClock.uptimeMillis();
            touch(down, MotionEvent.ACTION_DOWN, x, y);
            for (int i = 1; i <= 30; i++) {
                touch(down, MotionEvent.ACTION_MOVE, x, y + i * step);
                frame();
            }
            for (int i = 0; i < 4; i++) frame();
            List<Integer> held = edges();
            double blurred = contrast();
            touch(down, MotionEvent.ACTION_UP, x, y + 30 * step);
            double stretch = pitch(held) / pitch(rest) - 1;
            String percent = Math.round(stretch * 1000) / 10.0 + "%";
            result.putString("measure", "row pitch at rest " + pitch(rest) + " px, held " + pitch(held)
                    + " px, stretch " + percent + ", overlay contrast at rest " + sharp + ", held " + blurred + "\n");
            require(stretch > STRETCH, "a held drag past the top must keep the rows stretched: " + percent
                    + "\nrest " + rest + "\nheld " + held);
            require(blurred < 12, "the overlay must stay blurred while stretched: " + blurred);
            result.putString("stream", "ScrollStretchBackdropRegression: PASS (held stretch " + percent
                    + " under a blurred overlay, contrast " + Math.round(blurred) + ")\n");
        } catch (Throwable error) {
            result.putString("stream", "ScrollStretchBackdropRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (host != null) onMain(host::finish);
        }
        finish(status, result);
    }

    /** The mean distance between the edges of the rows (px). */
    private static double pitch(List<Integer> edges) {
        return (edges.get(edges.size() - 1) - edges.get(0)) / (double) (edges.size() - 1);
    }

    /** Screen y of each edge between a dark and a light row, down the middle between the status bar and the overlay. */
    private List<Integer> edges() {
        int[] at = new int[2], overlay = new int[2];
        onMain(() -> {
            host.scroll.getLocationOnScreen(at);
            host.overlay.getLocationOnScreen(overlay);
        });
        Bitmap image = getUiAutomation().takeScreenshot();
        require(image != null, "OS screenshot unavailable");
        try {
            List<Integer> edges = new ArrayList<>();
            int x = at[0] + host.scroll.getWidth() / 2;
            int top = at[1] + Math.round(80 * host.density), bottom = Math.min(image.getHeight(), overlay[1]);
            boolean dark = Color.red(image.getPixel(x, top)) < 128;
            for (int y = top + 1; y < bottom; y++) {
                boolean now = Color.red(image.getPixel(x, y)) < 128;
                if (now != dark) edges.add(y);
                dark = now;
            }
            return edges;
        } finally { image.recycle(); }
    }

    /** Standard deviation of red down the overlay's middle: the rows' sharp edges blurred away keep it low. */
    private double contrast() {
        int[] at = new int[2];
        onMain(() -> host.overlay.getLocationOnScreen(at));
        Bitmap image = getUiAutomation().takeScreenshot();
        require(image != null, "OS screenshot unavailable");
        try {
            double sum = 0, squares = 0;
            int count = 0;
            int x = at[0] + host.overlay.getWidth() / 2;
            for (int y = at[1] + 4; y < at[1] + host.overlay.getHeight() - 4; y++) {
                int red = Color.red(image.getPixel(x, y));
                sum += red; squares += red * red; count++;
            }
            return Math.sqrt(squares / count - Math.pow(sum / count, 2));
        } finally { image.recycle(); }
    }

    /**
     * Injects a touch, waiting only for its dispatch: a stretch not yet finished draws again on every frame
     * (`ScrollView.draw`), so the main thread does not go idle while the drag is held.
     */
    private void touch(long down, int action, float x, float y) {
        MotionEvent event = MotionEvent.obtain(down, SystemClock.uptimeMillis(), action, x, y, 0);
        event.setSource(android.view.InputDevice.SOURCE_TOUCHSCREEN);
        require(getUiAutomation().injectInputEvent(event, true), "touch not injected");
        event.recycle();
    }

    /** Waits for two frames to be drawn, without waiting for the main thread to go idle. */
    private void frame() throws Exception {
        CountDownLatch frame = new CountDownLatch(1);
        onMain(() -> host.root.postOnAnimation(() -> host.root.postOnAnimation(frame::countDown)));
        require(frame.await(5, TimeUnit.SECONDS), "window did not produce a frame");
    }

    private void afterFrame() throws Exception {
        frame();
        waitForIdleSync();
    }

    private void onMain(Runnable action) {
        AtomicReference<Throwable> failure = new AtomicReference<>();
        runOnMainSync(() -> { try { action.run(); } catch (Throwable error) { failure.set(error); } });
        if (failure.get() != null) throw new AssertionError(failure.get());
    }

    private static void require(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    /** A vertical scroll view of thin dark and light rows, a blurred overlay floating over its lower part. */
    public static final class HostActivity extends Activity {
        NshView owner;
        FrameLayout root;
        ScrollBox scroll;
        Box overlay;
        float density;

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            density = getResources().getDisplayMetrics().density;
            owner = new NshView(this);
            root = new FrameLayout(this);
            scroll = new ScrollBox(this, owner.mounter(), 2);
            root.addView(scroll, new FrameLayout.LayoutParams(-1, -1));
            int width = getResources().getDisplayMetrics().widthPixels, row = Math.round(8 * density), rows = 300;
            for (int i = 0; i < rows; i++) {
                Box cell = new Box(this, owner.mounter(), 100 + i);
                cell.decor.fill = i % 2 == 0 ? Color.rgb(20, 46, 68) : Color.WHITE;
                Box.Frame frame = Box.frame(cell);
                frame.left = 0; frame.top = i * row; frame.right = width; frame.bottom = (i + 1) * row;
                scroll.content.addView(cell, frame);
            }
            scroll.content.contentWidth = width;
            scroll.content.contentHeight = rows * row;
            overlay = new Box(this, owner.mounter(), 8);
            overlay.decor.fill = Color.argb(140, 255, 255, 255);
            FrameLayout.LayoutParams frame = new FrameLayout.LayoutParams(-1, Math.round(60 * density),
                    android.view.Gravity.BOTTOM);
            frame.leftMargin = frame.rightMargin = Math.round(16 * density);
            frame.bottomMargin = Math.round(24 * density);
            root.addView(overlay, frame);
            overlay.decor.setBlur(overlay, 14 * density);
            setContentView(root);
        }

        @Override protected void onDestroy() {
            if (overlay != null) overlay.decor.setBlur(overlay, 0);
            if (owner != null) owner.destroy();
            super.onDestroy();
        }
    }
}
