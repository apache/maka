package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Bundle;
import android.os.SystemClock;
import android.view.InputDevice;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import java.io.File;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.BooleanSupplier;
import java.util.function.Predicate;

/**
 * Under gesture navigation a slider's thumb at the edge of the screen is dragged, as a {@code SeekBar}'s is, where the
 * system would go back. The system keeps the rest: the edge beside the thumb, the place the thumb left, a thumb that is
 * disabled and one that moves up and down.
 */
public final class SliderBackGestureRegression extends Instrumentation {
    private HostActivity host;

    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        try {
            File bundle = new File(getTargetContext().getFilesDir(), "bundle.js");
            try (InputStream asset = getTargetContext().getAssets().open("bundle.js")) {
                Files.copy(asset, bundle.toPath(), StandardCopyOption.REPLACE_EXISTING);
            }
            Intent intent = new Intent(getTargetContext(), HostActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            host = (HostActivity) startActivitySync(intent);
            AtomicReference<String> failure = new AtomicReference<>();
            runOnMainSync(() -> {
                host.app = new NshView(host);
                host.app.setErrorListener(failure::set);
                host.setContentView(host.app);
                host.app.loadBundleFile(bundle);
            });
            await("the app did not show, error: " + failure.get(), () -> labeled("Switch") != null);
            settle();

            int width = host.app.getWidth(), middle = width / 2;
            swipe(2, host.app.getHeight() * 3 / 4, middle);
            require(host.backs == 1, "a swipe from the edge did not go back: is gesture navigation on?");

            int[] left = center("Left"), right = center("Right"), tall = center("Tall");
            swipe(left[0], left[1], middle);
            require(host.backs == 1, "dragging the thumb at the left edge went back: " + values());
            require(value(0) > 20, "the thumb at the left edge was not dragged: " + values());
            swipe(right[0], right[1], middle);
            require(host.backs == 1, "dragging the thumb at the right edge went back: " + values());
            require(value(1) < 80, "the thumb at the right edge was not dragged: " + values());

            swipe(2, left[1], middle);
            require(host.backs == 2, "the system does not have the edge back that the thumb left");
            swipe(tall[0], tall[1], middle);
            require(host.backs == 3, "a swipe across a vertical slider did not go back");

            int[] moved = center("Left");
            swipe(moved[0], moved[1], 2);
            require(host.backs == 3 && value(0) == 0, "the thumb was not dragged back to the edge: " + values());
            tap("Switch");
            await("the slider was not disabled", () -> values().endsWith("off"));
            settle();
            swipe(left[0], left[1], middle);
            require(host.backs == 4 && value(0) == 0, "a swipe from a disabled thumb did not go back: " + values());
            tap("Switch");
            await("the slider was not enabled", () -> values().endsWith("on"));
            settle();
            swipe(left[0], left[1], middle);
            require(host.backs == 4 && value(0) > 20, "an enabled thumb was not dragged: " + values());
            result.putString("stream", "SliderBackGestureRegression: PASS (left, right, beside, vertical, disabled)\n");
        } catch (Throwable error) {
            result.putString("stream", "SliderBackGestureRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        }
        finish(status, result);
    }

    /** Drags a finger from ({@code x}, {@code y}) sideways to {@code to}, as the system's gestures see it too. */
    private void swipe(int x, int y, int to) {
        long down = SystemClock.uptimeMillis();
        int steps = 20;
        for (int i = 0; i <= steps + 1; i++) {
            int action = i == 0 ? MotionEvent.ACTION_DOWN : i > steps ? MotionEvent.ACTION_UP : MotionEvent.ACTION_MOVE;
            touch(down, action, x + (to - x) * Math.min(i, steps) / steps, y);
            SystemClock.sleep(16);
        }
        settle();
    }

    private void tap(String label) {
        int[] at = center(label);
        long down = SystemClock.uptimeMillis();
        touch(down, MotionEvent.ACTION_DOWN, at[0], at[1]);
        touch(down, MotionEvent.ACTION_UP, at[0], at[1]);
    }

    private void touch(long down, int action, int x, int y) {
        MotionEvent event = MotionEvent.obtain(down, SystemClock.uptimeMillis(), action, x, y, 0);
        event.setSource(InputDevice.SOURCE_TOUCHSCREEN);
        getUiAutomation().injectInputEvent(event, true);
        event.recycle();
    }

    /** Lets the app draw and the system hear of the areas it keeps. */
    private void settle() {
        waitForIdleSync();
        SystemClock.sleep(500);
    }

    /** What the sliders are at, as the app shows it. */
    private String values() {
        AtomicReference<String> shown = new AtomicReference<>("");
        runOnMainSync(() -> {
            TextBox box = (TextBox) find(host.app, v -> v instanceof TextBox && ((TextBox) v).layout() != null);
            if (box != null) shown.set(box.layout().getText().toString());
        });
        return shown.get();
    }

    private int value(int slider) {
        return Integer.parseInt(values().split(" ")[slider * 2 + 1]);
    }

    private int[] center(String label) {
        int[] at = new int[2];
        runOnMainSync(() -> {
            View view = labeled(label);
            view.getLocationOnScreen(at);
            at[0] += view.getWidth() / 2;
            at[1] += view.getHeight() / 2;
        });
        return at;
    }

    private View labeled(String label) {
        return find(host.app, v -> v.getContentDescription() != null && label.contentEquals(v.getContentDescription()));
    }

    private static View find(View view, Predicate<View> wanted) {
        if (wanted.test(view)) return view;
        if (!(view instanceof ViewGroup)) return null;
        ViewGroup group = (ViewGroup) view;
        for (int i = 0; i < group.getChildCount(); i++) {
            View found = find(group.getChildAt(i), wanted);
            if (found != null) return found;
        }
        return null;
    }

    private void await(String what, BooleanSupplier done) {
        for (int i = 0; i < 100; i++) {
            if (done.getAsBoolean()) return;
            SystemClock.sleep(50);
        }
        throw new AssertionError(what);
    }

    private static void require(boolean ok, String what) {
        if (!ok) throw new AssertionError(what);
    }

    public static final class HostActivity extends Activity {
        NshView app;
        volatile int backs;

        @Override public void onBackPressed() {
            backs++;
        }

        @Override protected void onDestroy() {
            if (app != null) app.destroy();
            super.onDestroy();
        }
    }
}
