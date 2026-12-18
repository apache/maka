package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Bundle;
import android.os.SystemClock;
import android.view.InputDevice;
import android.view.MotionEvent;
import android.view.View;
import android.widget.FrameLayout;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.BooleanSupplier;

/**
 * Mouse hovers follow a box's pointerEvents as touches do: an inert overlay passes them to the view under it (a
 * screen reader's touch exploration is hovers too), and a box that turns inert while hovered leaves the hover.
 */
public final class HoverRoutingRegression extends Instrumentation {
    private static final int AUTO = 0, NONE = 1, BOX_NONE = 2, BOX_ONLY = 3;
    private HostActivity host;
    /** Each listener's enters and moves before the current step. */
    private final int[] entersBefore = new int[3], movesBefore = new int[3];
    /** Which views the last step left hovered. */
    private final boolean[] wasHovered = new boolean[3];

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
            await(() -> host.root.hasWindowFocus() && host.overlay.getWidth() > 0 && host.child.getWidth() > 0);
            waitForIdleSync();
            // P: the overlay's own area. Q: its child's.
            float px = host.overlay.getWidth() * 3 / 4f, py = host.overlay.getHeight() * 3 / 4f;
            float qx = host.child.getWidth() / 2f, qy = host.child.getHeight() / 2f;

            hover(AUTO, px, py);
            expect("auto takes the hover over its own area", true, false, false);
            hover(NONE, px, py);
            expect("none, turned so while hovered, leaves it to the view under it", false, false, true);
            hover(NONE, qx, qy);
            expect("none passes the hover over its child too", false, false, true);
            hover(AUTO, qx, qy);
            expect("auto gives the hover over its child to the child", false, true, false);
            hover(NONE, qx, qy);
            expect("none, turned so while its child is hovered, leaves the child", false, false, true);
            hover(BOX_ONLY, qx, qy);
            expect("box-only takes the hover over its child itself", true, false, false);
            hover(BOX_NONE, px, py);
            expect("box-none, turned so while hovered, passes its own area on", false, false, true);
            hover(BOX_NONE, qx, qy);
            expect("box-none gives the hover over its child to the child", false, true, false);
            hover(BOX_NONE, px, py);
            expect("box-none passes its own area on", false, false, true);
            hover(AUTO, px, py);
            expect("auto, turned so from box-none over its own area, takes the hover", true, false, false);
            onMain(() -> host.track(host.overlay, 0));
            hover(AUTO, px, py);
            expect("a listener replaced while hovered gets no second enter", true, false, false);
            hover(BOX_NONE, px, py);
            expect("box-none, turned so while hovered, passes its own area on again", false, false, true);
            hover(AUTO, qx, qy);
            expect("auto, turned so from box-none, gives the hover over its child to the child", false, true, false);
            hover(AUTO, qx * 3 / 2, qy * 3 / 2);
            expect("a move within the hovered child reaches it", false, true, false);
            result.putString("stream", "HoverRoutingRegression: PASS (auto, none, box-none, box-only)\n");
        } catch (Throwable error) {
            result.putString("stream", "HoverRoutingRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (host != null) onMain(host::finish);
        }
        finish(status, result);
    }

    /** Sets the overlay's pointerEvents and moves a mouse to ({@code x}, {@code y}) in it. */
    private void hover(int pointerEvents, float x, float y) {
        int[] at = new int[2];
        onMain(() -> {
            host.overlay.pointerEvents = pointerEvents;
            host.overlay.getLocationOnScreen(at);
            System.arraycopy(host.enters, 0, entersBefore, 0, 3);
            System.arraycopy(host.moves, 0, movesBefore, 0, 3);
        });
        long now = SystemClock.uptimeMillis();
        MotionEvent move = MotionEvent.obtain(now, now, MotionEvent.ACTION_HOVER_MOVE, at[0] + x, at[1] + y, 0);
        move.setSource(InputDevice.SOURCE_MOUSE);
        require(getUiAutomation().injectInputEvent(move, true), "hover was not injected");
        move.recycle();
        waitForIdleSync();
    }

    private void expect(String what, boolean overlay, boolean child, boolean below) {
        AtomicReference<String> state = new AtomicReference<>();
        onMain(() -> {
            require(host.listenerError == null, what + ": " + host.listenerError);
            boolean[] hovered = {overlay, child, below};
            for (int i = 0; i < 3; i++) {
                // The step's move (an enter, the window's first) reaches the view hovered after it, and no other
                // view enters on the way.
                require(!hovered[i] || host.moves[i] + host.enters[i] > movesBefore[i] + entersBefore[i],
                        what + ": the move did not reach listener " + i);
                require(hovered[i] || host.enters[i] == entersBefore[i], what + ": listener " + i + " entered");
                // A view that stays hovered gets the move itself, not another enter.
                require(!(hovered[i] && wasHovered[i]) || (host.moves[i] > movesBefore[i]
                        && host.enters[i] == entersBefore[i]), what + ": listener " + i + " got no plain move");
            }
            System.arraycopy(hovered, 0, wasHovered, 0, 3);
            require(host.listenerInside[0] == overlay && host.listenerInside[1] == child
                    && host.listenerInside[2] == below, "listener state differs from native hover state");
            state.set("overlay " + host.overlay.isHovered() + ", child " + host.child.isHovered()
                    + ", below " + host.below.isHovered());
        });
        require(state.get().equals("overlay " + overlay + ", child " + child + ", below " + below),
                what + ": " + state.get());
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

    /** A clickable view, and over it a clickable full-window box with a clickable child box in its top-left corner. */
    public static final class HostActivity extends Activity {
        NshView owner;
        FrameLayout root;
        View below;
        Box overlay, child;
        final boolean[] listenerInside = new boolean[3];
        final int[] enters = new int[3], moves = new int[3];
        /** The first unbalanced listener event, kept for the next check (thrown here it would end the process). */
        String listenerError;

        private void track(View view, int index) {
            view.setOnHoverListener((target, event) -> {
                int action = event.getActionMasked();
                String error = null;
                if (action == MotionEvent.ACTION_HOVER_ENTER) {
                    enters[index]++;
                    if (listenerInside[index]) error = "duplicate listener enter";
                    listenerInside[index] = true;
                } else if (action == MotionEvent.ACTION_HOVER_EXIT) {
                    if (!listenerInside[index]) error = "listener exit without enter";
                    listenerInside[index] = false;
                } else if (action == MotionEvent.ACTION_HOVER_MOVE) {
                    moves[index]++;
                    if (!listenerInside[index]) error = "listener move without enter";
                }
                if (error != null && listenerError == null) listenerError = error + " (view " + index + ")";
                return false;
            });
        }

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            owner = new NshView(this);
            root = new FrameLayout(this);
            below = new View(this);
            below.setClickable(true);
            root.addView(below, new FrameLayout.LayoutParams(-1, -1));
            overlay = new Box(this, owner.mounter(), 2);
            overlay.setClickable(true);
            root.addView(overlay, new FrameLayout.LayoutParams(-1, -1));
            child = new Box(this, owner.mounter(), 3);
            child.setClickable(true);
            track(overlay, 0);
            track(child, 1);
            track(below, 2);
            int side = Math.round(160 * getResources().getDisplayMetrics().density);
            Box.Frame frame = Box.frame(child);
            frame.right = side;
            frame.bottom = side;
            overlay.addView(child);
            setContentView(root);
        }

        @Override protected void onDestroy() {
            if (owner != null) owner.destroy();
            super.onDestroy();
        }
    }
}
