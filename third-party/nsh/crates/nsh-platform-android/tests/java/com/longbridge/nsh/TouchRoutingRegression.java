package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Context;
import android.content.Intent;
import android.graphics.RectF;
import android.os.Bundle;
import android.os.SystemClock;
import android.view.InputDevice;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.widget.FrameLayout;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.BooleanSupplier;

/**
 * A touch on a box that takes touches (pointerEvents auto) stays with it and its ancestors, as UIKit's hit test gives
 * it to the topmost view: a sibling under it never gets it (a dialog's backdrop under a press on the popup's
 * text, #3866), nor under a text, an image or a stack view. Through a view that takes none there (none, box-none
 * away from its children, transparent) it goes on to what is under it.
 *
 * Interactive glass (API 33+) goes by the same rules: without a handler it shows the press and leaves the touch to the
 * views around it, so a list scrolls by a drag that starts on it.
 */
public final class TouchRoutingRegression extends Instrumentation {
    private static final int AUTO = 0, NONE = 1, BOX_NONE = 2;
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
            await(() -> host.dialog.hasWindowFocus() && host.popup.getWidth() > 0 && host.label.getWidth() > 0);
            waitForIdleSync();
            float dp = host.getResources().getDisplayMetrics().density;

            tap(AUTO, false, 50 * dp, 50 * dp);
            expect("a press on the popup's label goes to the dialog, not the backdrop", "dialog");
            tap(AUTO, false, 150 * dp, 150 * dp);
            expect("a press on the popup's own area goes to the dialog, not the backdrop", "dialog");
            tap(AUTO, false, 100 * dp, 300 * dp);
            expect("a press outside the popup goes to the backdrop", "backdrop");
            tap(AUTO, true, 50 * dp, 50 * dp);
            expect("a label that takes presses gets its own", "label");
            tap(NONE, false, 150 * dp, 150 * dp);
            expect("through a popup with pointerEvents none, the backdrop gets it", "backdrop");
            tap(BOX_NONE, false, 150 * dp, 150 * dp);
            expect("through a box-none popup's own area, the backdrop gets it", "backdrop");
            tap(BOX_NONE, false, 50 * dp, 50 * dp);
            expect("a press on the label of a box-none popup goes to the dialog, not the backdrop", "dialog");
            onMain(() -> host.popup.setAlpha(0));
            tap(AUTO, false, 150 * dp, 150 * dp);
            expect("through a transparent popup, the backdrop gets it", "backdrop");
            onMain(() -> host.popup.setAlpha(1));
            String[] kinds = {"text", "image", "stack view"};
            for (int i = 0; i < kinds.length; i++) {
                int[] center = center(host.covers[i]);
                tap(AUTO, false, center[0], center[1]);
                expect("a press on a " + kinds[i] + " over the backdrop goes to the dialog, not the backdrop", "dialog");
                tap(AUTO, false, center[0], center[1] - host.covers[i].getHeight());
                expect("a press just above the " + kinds[i] + " goes to the backdrop", "backdrop");
            }
            if (android.os.Build.VERSION.SDK_INT >= 33) glass(dp);
            interceptReset(dp);
            selectionTap();
            result.putString("stream", "TouchRoutingRegression: PASS (covered siblings, text, image, stack, none, box-none, transparent, glass, disallow reset)\n");
        } catch (Throwable error) {
            result.putString("stream", "TouchRoutingRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (host != null) onMain(host::finish);
        }
        finish(status, result);
    }

    /** Interactive glass without a handler: held by a touch on it, which goes where it goes without the glass. */
    private void glass(float dp) throws Exception {
        onMain(() -> host.taken.setLength(0));
        int[] at = center(host.glass);
        long down = SystemClock.uptimeMillis();
        touch(down, MotionEvent.ACTION_DOWN, at[0], at[1]);
        expect("a press on interactive glass over the backdrop goes to the dialog, as on any box", "dialog");
        requireHeld(true, "interactive glass is held while pressed");
        touch(down, MotionEvent.ACTION_UP, at[0], at[1]);
        requireHeld(false, "the release ends the hold");

        down = SystemClock.uptimeMillis();
        touch(down, MotionEvent.ACTION_DOWN, at[0], at[1]);
        requireHeld(true, "interactive glass is held again");
        touch(down, MotionEvent.ACTION_CANCEL, at[0], at[1]);
        requireHeld(false, "a cancel ends the hold");

        at = center(host.header);
        down = SystemClock.uptimeMillis();
        touch(down, MotionEvent.ACTION_DOWN, at[0], at[1]);
        requireHeld(true, "a glass header in a list is held while pressed");
        for (int i = 1; i <= 10; i++) touch(down, MotionEvent.ACTION_MOVE, at[0], at[1] - i * 8 * dp);
        requireHeld(false, "the list's scroll ends the hold");
        AtomicReference<Integer> scrolled = new AtomicReference<>();
        onMain(() -> scrolled.set(((View) host.list.content.getParent()).getScrollY()));
        require(scrolled.get() > 0, "a drag that starts on a glass header scrolls its list");
        touch(down, MotionEvent.ACTION_UP, at[0], at[1] - 80 * dp);
    }

    /**
     * A touch a box hands to a child outside its bounds skips
     * {@code ViewGroup.dispatchTouchEvent}, which normally clears the request
     * children made not to intercept at each DOWN. The request must not stay
     * set: the next child's request would stop at the box, short of a scroll
     * view around it.
     */
    private void interceptReset(float dp) throws Exception {
        onMain(() -> {
            Mounter mounter = host.owner.mounter();
            ProbeGroup group = new ProbeGroup(host);
            Box box = new Box(host, mounter, 20);
            Box field = new Box(host, mounter, 21);
            Requesting child = new Requesting(host, mounter, 22);
            int size = Math.round(200 * dp), half = Math.round(50 * dp);
            // The field sits in the box's top-left corner and covers the
            // whole box outside its own bounds; the child sits outside the
            // field too, in the box's far corner.
            field.overflow = new RectF(0, 0, size, size);
            Box.Frame f = Box.frame(box);
            f.right = size;
            f.bottom = size;
            f = Box.frame(field);
            f.right = half;
            f.bottom = half;
            f = Box.frame(child);
            f.left = size / 2;
            f.top = size / 2;
            f.right = size / 2 + half;
            f.bottom = size / 2 + half;
            group.addView(box);
            box.addView(field);
            field.addView(child);
            Box.place(box);
            float x = size * 0.6f, y = size * 0.6f;
            long down = SystemClock.uptimeMillis();
            MotionEvent e = MotionEvent.obtain(down, down, MotionEvent.ACTION_DOWN, x, y, 0);
            require(group.dispatchTouchEvent(e), "the overflowing child did not take the first touch");
            e.recycle();
            require(child.downs == 1, "the child outside the field did not get the first DOWN");
            require(!group.requests.isEmpty() && group.requests.get(group.requests.size() - 1),
                    "the first touch's request did not reach the enclosing group");
            e = MotionEvent.obtain(down, down + 10, MotionEvent.ACTION_UP, x, y, 0);
            group.dispatchTouchEvent(e);
            e.recycle();

            group.requests.clear();
            long next = down + 1000;
            e = MotionEvent.obtain(next, next, MotionEvent.ACTION_DOWN, x, y, 0);
            require(group.dispatchTouchEvent(e), "the overflowing child did not take the second touch");
            e.recycle();
            require(child.downs == 2, "the child outside the field did not get the second DOWN");
            require(!group.requests.isEmpty() && group.requests.get(group.requests.size() - 1),
                    "the second touch's request stopped at the box short of the enclosing group");
            e = MotionEvent.obtain(next, next + 10, MotionEvent.ACTION_UP, x, y, 0);
            group.dispatchTouchEvent(e);
            e.recycle();
        });
    }

    /**
     * A touch no view takes: the surface leaves it, except while a text is selected. The release then ends the
     * selection, so the surface hears the rest of the gesture.
     */
    private void selectionTap() {
        onMain(() -> {
            Mounter mounter = host.owner.mounter();
            for (boolean selected : new boolean[] {false, true}) {
                mounter.selectedArea = selected ? new SelectableView(mounter, host.owner, 20) : null;
                long down = SystemClock.uptimeMillis();
                MotionEvent e = MotionEvent.obtain(down, down, MotionEvent.ACTION_DOWN, 10, 10, 0);
                boolean taken = host.owner.dispatchTouchEvent(e);
                e.setAction(MotionEvent.ACTION_CANCEL);
                host.owner.dispatchTouchEvent(e);
                e.recycle();
                mounter.selectedArea = null;
                require(taken == selected, "a touch no view takes, " + (selected ? "with" : "without")
                        + " a selection: the surface " + (taken ? "took" : "left") + " it");
            }
        });
    }

    private void requireHeld(boolean held, String what) {
        AtomicBoolean state = new AtomicBoolean();
        onMain(() -> state.set(host.owner.mounter().holdsGlass()));
        require(state.get() == held, what + ": held is " + state.get());
    }

    /** One event of a touch that went down at {@code down}, at ({@code x}, {@code y}) of the dialog. */
    private void touch(long down, int action, float x, float y) {
        int[] at = new int[2];
        onMain(() -> host.dialog.getLocationOnScreen(at));
        MotionEvent e = MotionEvent.obtain(down, SystemClock.uptimeMillis(), action, at[0] + x, at[1] + y, 0);
        e.setSource(InputDevice.SOURCE_TOUCHSCREEN);
        require(getUiAutomation().injectInputEvent(e, true), "touch was not injected");
        e.recycle();
        waitForIdleSync();
    }

    /**
     * Sets the popup's pointerEvents and whether its label takes presses, then taps ({@code x}, {@code y}) of the dialog.
     * A tap that never reaches the activity's window (a heads-up notification, an "isn't responding" dialog or the
     * status bar over it) is tried again, so what {@link #expect} sees is how the views routed it.
     */
    private void tap(int pointerEvents, boolean labelTakes, float x, float y) throws InterruptedException {
        int[] at = new int[2];
        for (int attempt = 0; ; attempt++) {
            onMain(() -> {
                host.popup.pointerEvents = pointerEvents;
                host.label.takes = labelTakes;
                host.taken.setLength(0);
                host.reached = false;
                host.dialog.getLocationOnScreen(at);
            });
            long now = SystemClock.uptimeMillis();
            for (int action : new int[] {MotionEvent.ACTION_DOWN, MotionEvent.ACTION_UP}) {
                MotionEvent e = MotionEvent.obtain(now, SystemClock.uptimeMillis(), action, at[0] + x, at[1] + y, 0);
                e.setSource(InputDevice.SOURCE_TOUCHSCREEN);
                require(getUiAutomation().injectInputEvent(e, true), "touch was not injected");
                e.recycle();
            }
            waitForIdleSync();
            AtomicBoolean reached = new AtomicBoolean();
            onMain(() -> reached.set(host.reached));
            if (reached.get()) return;
            require(attempt < 20, "the DOWN at (" + x + ", " + y + ") never reached the test's window: another window is over it");
            Thread.sleep(500);
        }
    }

    /** The center of {@code v}, in the dialog. */
    private int[] center(View v) {
        int[] at = new int[2], dialog = new int[2];
        onMain(() -> {
            v.getLocationOnScreen(at);
            host.dialog.getLocationOnScreen(dialog);
            at[0] += v.getWidth() / 2 - dialog[0];
            at[1] += v.getHeight() / 2 - dialog[1];
        });
        return at;
    }

    private void expect(String what, String taker) {
        AtomicReference<String> state = new AtomicReference<>();
        onMain(() -> state.set(host.taken.toString()));
        require(state.get().equals(taker), what + ": the DOWN went to [" + state.get() + "]");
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

    /** A box whose own touch handling notes the DOWNs that reach it, taking them when {@code takes}. */
    static final class Recording extends Box {
        final String name;
        final StringBuilder taken;
        boolean takes;

        Recording(Context context, Mounter mounter, int id, String name, StringBuilder taken, boolean takes) {
            super(context, mounter, id);
            this.name = name;
            this.taken = taken;
            this.takes = takes;
        }

        @Override public boolean onTouchEvent(MotionEvent e) {
            if (!takes) return false;
            if (e.getActionMasked() == MotionEvent.ACTION_DOWN) taken.append(name);
            return true;
        }
    }

    /** A box that takes touches and asks its ancestors not to intercept them, as a panning or scrolling child does. */
    static final class Requesting extends Box {
        int downs;

        Requesting(Context context, Mounter mounter, int id) {
            super(context, mounter, id);
        }

        @Override public boolean onTouchEvent(MotionEvent e) {
            if (e.getActionMasked() == MotionEvent.ACTION_DOWN) {
                downs++;
                if (getParent() != null) getParent().requestDisallowInterceptTouchEvent(true);
            }
            return true;
        }
    }

    /** An enclosing view group that records the disallow-intercept requests passed up to it. */
    static final class ProbeGroup extends ViewGroup {
        final java.util.ArrayList<Boolean> requests = new java.util.ArrayList<>();

        ProbeGroup(Context context) {
            super(context);
        }

        @Override public void requestDisallowInterceptTouchEvent(boolean disallow) {
            requests.add(disallow);
            super.requestDisallowInterceptTouchEvent(disallow);
        }

        @Override protected void onLayout(boolean changed, int l, int t, int r, int b) {}
    }

    /**
     * A dialog as the core builds one: a backdrop that takes presses filling it and, over the backdrop's top-left
     * corner, a popup that takes none, holding a label. The dialog itself takes what its children leave.
     */
    public static final class HostActivity extends Activity {
        final StringBuilder taken = new StringBuilder();
        // Whether the last DOWN reached this activity's window at all.
        boolean reached;
        NshView owner;
        Recording dialog, backdrop, popup, label;
        View[] covers;
        /** Interactive glass without a handler: over the backdrop, and as the header of a list. */
        Box glass, header;
        ScrollBox list;

        /** A box of interactive glass at ({@code left}, {@code top}), 100 by 60 dp. */
        private Box glassBox(Mounter mounter, int id, int left, int top) {
            int dp = Math.round(getResources().getDisplayMetrics().density);
            Box box = new Box(this, mounter, id);
            Effects fx = new Effects();
            fx.glass = 1;
            fx.glassInteractive = true;
            box.decor.setBackdrop(box, fx, dp);
            Box.Frame f = Box.frame(box);
            f.left = left * dp;
            f.top = top * dp;
            f.right = f.left + 100 * dp;
            f.bottom = f.top + 60 * dp;
            return box;
        }

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            owner = new NshView(this);
            Mounter mounter = owner.mounter();
            int dp = Math.round(getResources().getDisplayMetrics().density);
            // Feeds the touch tracker as a surface's root view does (`NshView`).
            FrameLayout root = new FrameLayout(this) {
                private final TouchTracker touches = new TouchTracker(mounter, this);

                @Override public boolean dispatchTouchEvent(MotionEvent e) {
                    boolean tracking = touches.onTouch(e);
                    return super.dispatchTouchEvent(e) || tracking || mounter.holdsGlass();
                }
            };
            // Below the status bar: targeting API 35, the window is edge to edge there, and a tap at the dialog's
            // top-left would land on the status bar instead (the DOWN going to no view of ours).
            root.setFitsSystemWindows(true);
            dialog = new Recording(this, mounter, 2, "dialog", taken, true);
            root.addView(dialog, new FrameLayout.LayoutParams(-1, -1));
            backdrop = new Recording(this, mounter, 3, "backdrop", taken, true);
            Box.Frame f = Box.frame(backdrop);
            f.right = 10000;
            f.bottom = 10000;
            dialog.addView(backdrop);
            popup = new Recording(this, mounter, 4, "popup", taken, false);
            f = Box.frame(popup);
            f.right = 200 * dp;
            f.bottom = 200 * dp;
            dialog.addView(popup);
            label = new Recording(this, mounter, 5, "label", taken, false);
            f = Box.frame(label);
            f.right = 100 * dp;
            f.bottom = 100 * dp;
            popup.addView(label);
            // A text, an image and a stack view over the backdrop, below the popup, each taking no touches.
            covers = new View[] {new TextBox(this, mounter, 6), new ImageBox(this, 7, null, null), new StackBox(this, mounter, 8)};
            for (int i = 0; i < covers.length; i++) {
                f = Box.frame(covers[i]);
                f.left = 250 * dp;
                f.top = (250 + 80 * i) * dp;
                f.right = 350 * dp;
                f.bottom = (290 + 80 * i) * dp;
                dialog.addView(covers[i]);
            }
            glass = glassBox(mounter, 9, 250, 100);
            dialog.addView(glass);
            list = new ScrollBox(this, mounter, 10);
            f = Box.frame(list);
            f.top = 320 * dp;
            f.right = 200 * dp;
            f.bottom = 470 * dp;
            list.content.contentHeight = 600 * dp;
            header = glassBox(mounter, 11, 0, 0);
            list.content.addView(header);
            dialog.addView(list);
            // Under targetSdk 35 the window is edge to edge: keep the dialog clear of the status bar and cutout so
            // a tap near its top-left reaches it, not the system UI.
            if (android.os.Build.VERSION.SDK_INT >= 30) root.setOnApplyWindowInsetsListener((v, insets) -> {
                android.graphics.Insets bars = insets.getInsets(
                        android.view.WindowInsets.Type.systemBars() | android.view.WindowInsets.Type.displayCutout());
                v.setPadding(bars.left, bars.top, bars.right, bars.bottom);
                return insets;
            });
            setContentView(root);
        }

        @Override public boolean dispatchTouchEvent(MotionEvent e) {
            if (e.getActionMasked() == MotionEvent.ACTION_DOWN) reached = true;
            return super.dispatchTouchEvent(e);
        }

        @Override protected void onDestroy() {
            if (owner != null) owner.destroy();
            super.onDestroy();
        }
    }
}
