package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Bundle;
import java.util.concurrent.atomic.AtomicReference;

/**
 * A deleted view leaves nothing behind in the mounter's maps (#6028). Before the fix, a scroll view deleted while it
 * still had sticky cells (a List with sticky headers or a built-in scroll bar) stayed in {@code stickyHosts} with its
 * scroller, content and spinner: 4 views per removed list, never freed. Its cells' animated offsets stayed in
 * {@code stickyOffsets}, and every styled view kept its entry in {@code effects}. Node ids are never reused, so no
 * later view overwrote one.
 *
 * <pre>
 * python3 crates/nsh-platform-android/tests/delete-forgets/run.py
 * </pre>
 */
public final class DeleteForgetsRegression extends Instrumentation {
    private static final int SCROLL = 10, CELL = 11, ROW = 12, OTHER = 20;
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
            // The core deletes a released subtree's nodes in either order: the scroll view first, or its cells.
            onMain(() -> scrollViewGoes(true));
            onMain(() -> scrollViewGoes(false));
            onMain(this::cellTakenOver);
            result.putString("stream", "DeleteForgetsRegression: PASS (scroll view then cell, cell then scroll view, cell taken over)\n");
        } catch (Throwable error) {
            result.putString("stream", "DeleteForgetsRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (host != null) onMain(host::finish);
        }
        finish(status, result);
    }

    /** A list with a sticky cell (animated further in) and a styled row is deleted: no entry stays. */
    private void scrollViewGoes(boolean scrollFirst) {
        Mounter m = host.owner.mounter();
        ScrollBox scroll = host.scroll(SCROLL);
        host.styled(host.cell(scroll, CELL));
        host.styled(host.cell(scroll, ROW));
        host.styled(scroll);
        sticky(scroll, CELL);
        m.stickyOffsets.put(CELL, 8f);
        require(m.stickyHosts.get(CELL) == scroll, "the cell's scroll view pins it");
        require(m.effects.size() == 3, "each styled view has its effects (" + m.effects.size() + ")");

        int[] order = scrollFirst ? new int[] {SCROLL, CELL, ROW} : new int[] {CELL, ROW, SCROLL};
        m.root.removeView(scroll);
        for (int id : order) m.delete(id);
        String when = scrollFirst ? " (scroll view deleted first)" : " (cells deleted first)";
        require(m.stickyHosts.isEmpty(), "no sticky cell points at the deleted scroll view" + when);
        require(m.stickyOffsets.isEmpty(), "no animated sticky offset stays" + when);
        require(m.effects.size() == 0, "no effects stay for the deleted views" + when + " (" + m.effects.size() + ")");
    }

    /** A cell moved to another scroll view keeps its entries when the scroll view it left is deleted. */
    private void cellTakenOver() {
        Mounter m = host.owner.mounter();
        ScrollBox old = host.scroll(SCROLL), other = host.scroll(OTHER);
        host.cell(old, CELL);
        sticky(old, CELL);
        sticky(other, CELL);
        m.stickyOffsets.put(CELL, 8f);
        m.root.removeView(old);
        m.delete(SCROLL);
        require(m.stickyHosts.get(CELL) == other, "the cell stays with the scroll view that took it");
        require(m.stickyOffsets.containsKey(CELL), "the cell keeps its animated offset");
        m.root.removeView(other);
        m.delete(CELL);
        m.delete(OTHER);
        require(m.stickyHosts.isEmpty() && m.stickyOffsets.isEmpty() && m.effects.size() == 0, "all gone at the end");
    }

    /** `STICKY_CELLS`: cell {@code id} sticks to the top of {@code scroll}. */
    private static void sticky(ScrollBox scroll, int id) {
        scroll.setSticky(new int[] {id}, new float[] {0}, new float[] {1000}, new boolean[] {false});
    }

    private void onMain(Runnable action) {
        AtomicReference<Throwable> failure = new AtomicReference<>();
        runOnMainSync(() -> { try { action.run(); } catch (Throwable error) { failure.set(error); } });
        if (failure.get() != null) throw new AssertionError(failure.get());
    }

    private static void require(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    /** A host view with no engine: the test makes the views and their entries as a batch would. */
    public static final class HostActivity extends Activity {
        NshView owner;

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            owner = new NshView(this);
            owner.destroy();
            setContentView(owner);
        }

        ScrollBox scroll(int id) {
            Mounter m = owner.mounter();
            ScrollBox scroll = new ScrollBox(this, m, id);
            m.root.addView(scroll);
            m.views.put(id, scroll);
            return scroll;
        }

        Box cell(ScrollBox scroll, int id) {
            Mounter m = owner.mounter();
            Box cell = new Box(this, m, id);
            scroll.content.addView(cell);
            m.views.put(id, cell);
            return cell;
        }

        /** What `VIEW_STYLE` keeps for every view it styles. */
        void styled(android.view.View v) {
            owner.mounter().effects.put(((Node) v).nodeId(), new Effects());
        }

        @Override protected void onDestroy() {
            if (owner != null) owner.destroy();
            super.onDestroy();
        }
    }
}
