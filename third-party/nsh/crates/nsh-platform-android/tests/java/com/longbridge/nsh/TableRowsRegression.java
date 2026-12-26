package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Bundle;
import android.os.SystemClock;
import android.view.InputDevice;
import android.view.MotionEvent;
import android.view.View;
import android.view.accessibility.AccessibilityNodeInfo;
import android.widget.FrameLayout;
import java.util.concurrent.atomic.AtomicReference;

/**
 * Native instrumentation: a table's rows, drawn in a box that takes no pointer under the scroll view that scrolls them,
 * are that scroll view's content for a screen reader, and a finger that explores finds them; a mouse does not.
 */
public final class TableRowsRegression extends Instrumentation {
    private static final int NONE = 1;

    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        HostActivity host = null;
        try {
            Intent intent = new Intent(getTargetContext(), HostActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            host = (HostActivity) startActivitySync(intent);
            HostActivity h = host;
            waitForIdleSync();
            readsRowsInTheirScrollView(h);
            onMain(() -> {
                java.util.ArrayList<View> of = new java.util.ArrayList<>();
                h.scroll.scroller().addChildrenForAccessibility(of);
                check(of.contains(h.rows), "the scroll view after the rows has them");
                of.clear();
                h.other.scroller().addChildrenForAccessibility(of);
                check(!of.contains(h.rows), "a second scroll view after them does not");
                float x = h.row.getWidth() / 2f, y = h.row.getHeight() / 2f;
                h.hover(MotionEvent.ACTION_HOVER_ENTER, InputDevice.SOURCE_TOUCHSCREEN, MotionEvent.TOOL_TYPE_FINGER, x, y);
                check(h.row.isHovered() && !h.hit.isHovered(), "a finger explores the row, not the layer over it");
                h.hover(MotionEvent.ACTION_HOVER_EXIT, InputDevice.SOURCE_TOUCHSCREEN, MotionEvent.TOOL_TYPE_FINGER, x, y);
                check(!h.row.isHovered(), "the finger left the row");
                h.hover(MotionEvent.ACTION_HOVER_ENTER, InputDevice.SOURCE_MOUSE, MotionEvent.TOOL_TYPE_MOUSE, x, y);
                check(h.hit.isHovered() && !h.row.isHovered(), "a mouse hovers the layer that takes the presses");
                h.hover(MotionEvent.ACTION_HOVER_EXIT, InputDevice.SOURCE_MOUSE, MotionEvent.TOOL_TYPE_MOUSE, x, y);
                // Any other box that takes no pointer stays out of a finger's way.
                h.rows.rowsLayer = false;
                h.hover(MotionEvent.ACTION_HOVER_ENTER, InputDevice.SOURCE_TOUCHSCREEN, MotionEvent.TOOL_TYPE_FINGER, x, y);
                check(h.hit.isHovered() && !h.row.isHovered(), "an inert box is not explored");
            });
            result.putString("stream", "TableRowsRegression: PASS\n");
        } catch (Throwable error) {
            result.putString("stream", "TableRowsRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (host != null) onMain(host::finish);
        }
        finish(status, result);
    }

    /** The row's node is in the tree once, inside the vertical scroll view, and names its parents as they list it. */
    private void readsRowsInTheirScrollView(HostActivity host) throws Exception {
        AccessibilityNodeInfo root = null;
        long deadline = SystemClock.uptimeMillis() + 5000;
        while (SystemClock.uptimeMillis() < deadline) {
            root = getUiAutomation().getRootInActiveWindow();
            if (root != null && count(root, "Tomato") > 0) break;
            Thread.sleep(50);
        }
        check(root != null && count(root, "Tomato") == 1, "the row is read once");
        AccessibilityNodeInfo at = find(root, "Tomato");
        boolean scrolled = false;
        for (at = at.getParent(); at != null; at = at.getParent()) {
            if ("android.widget.ScrollView".contentEquals(at.getClassName())) scrolled = true;
        }
        check(scrolled, "the row's parents have the scroll view");
        AccessibilityNodeInfo columns = byClass(root, "android.widget.HorizontalScrollView");
        check(columns == null || !columns.isFocusable(), "the empty horizontal scroll view is a stop");
    }

    private static int count(AccessibilityNodeInfo node, String name) {
        int found = name.equals(String.valueOf(node.getContentDescription())) ? 1 : 0;
        for (int i = 0; i < node.getChildCount(); i++) {
            AccessibilityNodeInfo child = node.getChild(i);
            if (child != null) found += count(child, name);
        }
        return found;
    }

    private static AccessibilityNodeInfo find(AccessibilityNodeInfo node, String name) {
        if (name.equals(String.valueOf(node.getContentDescription()))) return node;
        for (int i = 0; i < node.getChildCount(); i++) {
            AccessibilityNodeInfo child = node.getChild(i), found = child == null ? null : find(child, name);
            if (found != null) return found;
        }
        return null;
    }

    private static AccessibilityNodeInfo byClass(AccessibilityNodeInfo node, String name) {
        if (name.contentEquals(node.getClassName())) return node;
        for (int i = 0; i < node.getChildCount(); i++) {
            AccessibilityNodeInfo child = node.getChild(i), found = child == null ? null : byClass(child, name);
            if (found != null) return found;
        }
        return null;
    }

    private static void check(boolean condition, String what) {
        if (!condition) throw new AssertionError("failed: " + what);
    }

    private void onMain(Runnable action) {
        AtomicReference<Throwable> failure = new AtomicReference<>();
        runOnMainSync(() -> { try { action.run(); } catch (Throwable error) { failure.set(error); } });
        if (failure.get() != null) throw new AssertionError(failure.get());
    }

    /** A table's layers: the rows, and over them a vertical scroll view of a horizontal one of the box presses go to. */
    public static final class HostActivity extends Activity {
        NshView owner;
        FrameLayout root;
        Box rows, row, hit;
        ScrollBox scroll, other;

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            owner = new NshView(this);
            Mounter m = owner.mounter();
            root = new FrameLayout(this);
            Box table = new Box(this, m, 2);
            root.addView(table, new FrameLayout.LayoutParams(-1, -1));
            int w = getResources().getDisplayMetrics().widthPixels, h = 600;

            rows = new Box(this, m, 3);
            rows.pointerEvents = NONE;
            rows.rowsLayer = true;
            new A11y(m, 3).apply(rows);
            row = new Box(this, m, 4);
            row.setClickable(true);
            row.setContentDescription("Tomato");
            place(rows, row, w, 100);
            place(table, rows, w, h);

            ScrollBox columns = new ScrollBox(this, m, 6);
            columns.configure(true, false, 0);
            hit = new Box(this, m, 7);
            hit.setClickable(true);
            hit.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            place(columns.content, hit, w, h * 4);
            columns.setContentSize(w, h * 4);
            scroll = new ScrollBox(this, m, 5);
            scroll.configure(false, false, 0);
            place(scroll.content, columns, w, h * 4);
            scroll.setContentSize(w, h * 4);
            place(table, scroll, w, h);
            // Beside the table's own, below it.
            other = new ScrollBox(this, m, 8);
            other.configure(false, false, 0);
            place(table, other, w, h);
            Box.frame(other).top = h;
            Box.frame(other).bottom = h * 2;
            setContentView(root);
        }

        private static void place(android.view.ViewGroup parent, View child, int width, int height) {
            Box.Frame frame = Box.frame(child);
            frame.right = width;
            frame.bottom = height;
            parent.addView(child);
        }

        void hover(int action, int source, int tool, float x, float y) {
            MotionEvent.PointerProperties pointer = new MotionEvent.PointerProperties();
            pointer.toolType = tool;
            MotionEvent.PointerCoords at = new MotionEvent.PointerCoords();
            at.x = x;
            at.y = y;
            long now = SystemClock.uptimeMillis();
            MotionEvent e = MotionEvent.obtain(now, now, action, 1, new MotionEvent.PointerProperties[] {pointer},
                    new MotionEvent.PointerCoords[] {at}, 0, 0, 1, 1, 0, 0, source, 0);
            root.dispatchGenericMotionEvent(e);
            e.recycle();
        }

        @Override protected void onDestroy() {
            if (owner != null) owner.destroy();
            super.onDestroy();
        }
    }
}
