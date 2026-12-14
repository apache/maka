package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.app.UiAutomation;
import android.content.Intent;
import android.graphics.Rect;
import android.os.Bundle;
import android.os.SystemClock;
import android.view.Choreographer;
import android.view.accessibility.AccessibilityEvent;
import android.view.accessibility.AccessibilityManager;
import android.view.accessibility.AccessibilityNodeInfo;
import java.util.List;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.BooleanSupplier;

/**
 * Transforms the core animates every frame (a looping spinner's rotation, a sliding bar, a pulsing
 * box with a child) send accessibility services no content change while they run, as the platform's
 * own view animations do: View's transform setters report a subtree change whenever the value
 * moves, which a screen reader (or `uiautomator`, which then never sees the window idle) would get
 * every 100 ms for as long as a spinner turns. A real change during the animation still reports,
 * a change the frames held reports with the next batch, and the views report their final place
 * once the animations rest; the transforms stay the views' own, so touches and the nodes' bounds
 * follow them.
 */
public final class TransformA11yRegression extends Instrumentation {
    private static final int SPINNER = 3, BAR = 4, GROUP = 5, DOT = 6;
    private static final int TRANSLATE_X = 1, SCALE = 3, ROTATE = 6;
    private HostActivity host;
    private final AtomicInteger changes = new AtomicInteger();

    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        Frames frames = new Frames();
        try {
            // A connected UiAutomation is an accessibility service: the app's views report to it.
            UiAutomation automation = getUiAutomation();
            String pkg = getTargetContext().getPackageName();
            automation.setOnAccessibilityEventListener(event -> {
                if (event.getEventType() == AccessibilityEvent.TYPE_WINDOW_CONTENT_CHANGED
                        && pkg.contentEquals(event.getPackageName())) {
                    changes.incrementAndGet();
                }
            });
            Intent intent = new Intent(getTargetContext(), HostActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            host = (HostActivity) startActivitySync(intent);
            AccessibilityManager manager = getTargetContext().getSystemService(AccessibilityManager.class);
            await(() -> host.owner.hasWindowFocus() && manager.isEnabled() && host.bar.getWidth() > 0);
            waitForIdleSync();
            quiet(1000);

            changes.set(0);
            onMain(() -> Choreographer.getInstance().postFrameCallback(frames));
            Thread.sleep(2000);
            require(frames.count.get() >= 30, "too few frames ran: " + frames.count.get());
            require(changes.get() == 0, "animated frames sent " + changes.get() + " content changes in 2 s");

            // The bar is held (its report waits for the animation's end): a new label still reports.
            changes.set(0);
            onMain(() -> host.bar.setContentDescription("moving bar"));
            awaitChanges("a new label while the bar moves");

            onMain(() -> frames.running = false);
            quiet(500);
            // The spinner's report is held, so its own change waits for the next batch, which
            // reports what the frames held.
            changes.set(0);
            onMain(() -> host.spinner.offsetLeftAndRight(4));
            Thread.sleep(400);
            require(changes.get() == 0, "a held view reported on its own: " + changes.get());
            onMain(() -> host.owner.mounter().reportMoves());
            awaitChanges("the next batch");

            // At rest, once: the final place.
            quiet(500);
            changes.set(0);
            onMain(() -> host.frame(1, false));
            awaitChanges("the animations' rest");
            float density = getTargetContext().getResources().getDisplayMetrics().density;
            AtomicReference<String> transforms = new AtomicReference<>();
            int[] barAt = new int[2], ownerAt = new int[2];
            onMain(() -> {
                host.bar.getLocationOnScreen(barAt);
                host.owner.getLocationOnScreen(ownerAt);
                ownerAt[0] += host.bar.getLeft();
                transforms.set(host.spinner.getRotation() + " " + host.bar.getTranslationX() + " "
                        + host.group.getScaleX());
            });
            float[] last = host.values(1);
            require(transforms.get().equals(last[0] + " " + last[1] * density + " " + last[2]),
                    "the views' transforms at rest: " + transforms.get());
            // The node is where the bar shows: its bounds include the translation.
            AccessibilityNodeInfo root = automation.getRootInActiveWindow();
            require(root != null, "no accessibility root");
            List<AccessibilityNodeInfo> found = root.findAccessibilityNodeInfosByText("moving bar");
            require(found.size() == 1, "bar nodes: " + found.size());
            Rect bounds = new Rect();
            found.get(0).getBoundsInScreen(bounds);
            require(Math.abs(barAt[0] - ownerAt[0] - last[1] * density) <= 1,
                    "bar shown at " + barAt[0] + ", laid out at " + ownerAt[0]);
            require(Math.abs(bounds.left - barAt[0]) <= 1, "bar node at " + bounds.left + ", shown at " + barAt[0]);
            result.putString("stream", "TransformA11yRegression: PASS (rotate, translate, scale)\n");
        } catch (Throwable error) {
            result.putString("stream", "TransformA11yRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            frames.running = false;
            if (host != null) onMain(host::finish);
        }
        finish(status, result);
    }

    /** Drives the animated values once a frame, as the core's ticks do. */
    private final class Frames implements Choreographer.FrameCallback {
        volatile boolean running = true;
        final AtomicInteger count = new AtomicInteger();
        private long start;

        @Override public void doFrame(long nanos) {
            if (!running) return;
            if (start == 0) start = nanos;
            host.frame((nanos - start) / 1e9f, true);
            count.incrementAndGet();
            Choreographer.getInstance().postFrameCallback(this);
        }
    }

    /** Waits until no content change came for {@code ms}. */
    private void quiet(long ms) throws Exception {
        long deadline = SystemClock.uptimeMillis() + 10000;
        while (SystemClock.uptimeMillis() < deadline) {
            int before = changes.get();
            Thread.sleep(ms);
            if (changes.get() == before) return;
        }
        throw new AssertionError("content changes did not stop");
    }

    private void awaitChanges(String what) throws Exception {
        long deadline = SystemClock.uptimeMillis() + 2000;
        while (changes.get() == 0) {
            if (SystemClock.uptimeMillis() > deadline) throw new AssertionError(what + " sent no content change");
            Thread.sleep(20);
        }
    }

    private void await(BooleanSupplier condition) throws Exception {
        long deadline = SystemClock.uptimeMillis() + 10000;
        AtomicBoolean done = new AtomicBoolean();
        do {
            onMain(() -> done.set(condition.getAsBoolean()));
            if (done.get()) return;
            Thread.sleep(20);
        } while (SystemClock.uptimeMillis() < deadline);
        throw new AssertionError("native condition timed out");
    }

    private void onMain(Runnable action) {
        AtomicReference<Throwable> failure = new AtomicReference<>();
        runOnMainSync(() -> { try { action.run(); } catch (Throwable error) { failure.set(error); } });
        if (failure.get() != null) throw new AssertionError(failure.get());
    }

    private static void require(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    /**
     * Under the host's root box: a spinner (a box without children), a labeled bar and a box with
     * a child (it reports through an ancestor, the host), each with an animated transform.
     */
    public static final class HostActivity extends Activity {
        NshView owner;
        Box spinner, bar, group;

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            owner = new NshView(this);
            // No engine: the test hands the mounter what a running animation's ticks would (an
            // engine of its own, animating nothing, would say on each frame that all rest).
            owner.destroy();
            Mounter mounter = owner.mounter();
            int unit = Math.round(48 * getResources().getDisplayMetrics().density);
            spinner = box(mounter, SPINNER, unit, unit);
            bar = box(mounter, BAR, unit, 3 * unit);
            bar.setContentDescription("bar");
            group = box(mounter, GROUP, unit, 5 * unit);
            Box dot = new Box(this, mounter, DOT);
            Box.Frame frame = Box.frame(dot);
            frame.right = unit / 2;
            frame.bottom = unit / 2;
            group.addView(dot);
            setContentView(owner);
        }

        private Box box(Mounter mounter, int id, int side, int top) {
            Box box = new Box(this, mounter, id);
            Box.Frame frame = Box.frame(box);
            frame.left = side;
            frame.top = top;
            frame.right = 2 * side;
            frame.bottom = top + side;
            box.decor.fill = 0xff3b82f6;
            mounter.root.addView(box);
            mounter.views.put(id, box);
            return box;
        }

        /** The spinner's rotation, the bar's x translation (points) and the group's scale at {@code t} s. */
        float[] values(float t) {
            return new float[] {(t * 300) % 360, 40 + 40 * (float) Math.sin(t * 4), 0.8f + 0.2f * (float) Math.sin(t * 5)};
        }

        /** Hands the mounter the values at {@code t}, as a tick does; {@code running}: more frames to come. */
        void frame(float t, boolean running) {
            float[] v = values(t);
            owner.mounter().outputs(new float[] {
                running ? 1 : 0,
                Float.intBitsToFloat(SPINNER), ROTATE, v[0],
                Float.intBitsToFloat(BAR), TRANSLATE_X, v[1],
                Float.intBitsToFloat(GROUP), SCALE, v[2],
            });
        }

        @Override protected void onDestroy() {
            if (owner != null) owner.destroy();
            super.onDestroy();
        }
    }
}
