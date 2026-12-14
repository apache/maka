package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Bundle;
import android.os.SystemClock;
import android.widget.FrameLayout;
import java.util.Arrays;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.BooleanSupplier;

/**
 * A page leaving a stack slides off over the page it reveals, however it leaves: the app popping it
 * (`stack.pop()`), the app setting fewer routes (one or several pages at once), or the back button. A push
 * slides the new page in over the one below, and a pop during a push reveals the right page. Before #5298, a pop
 * the app made ordered the children like the new stack before it animated, so the revealed page was drawn over the
 * one sliding away.
 */
public final class StackPopOrderRegression extends Instrumentation {
    private static final int STACK = 2, LIST = 3, PAGE = 4, DETAIL = 5;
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
            await(() -> host.stack.getWidth() > 0);
            waitForIdleSync();

            routes(LIST);
            settled(LIST);

            routes(LIST, PAGE);
            drawnOver("a push slides the new page in over the list", PAGE, LIST);
            settled(PAGE);

            routes(LIST);
            drawnOver("stack.pop() slides the page off over the list", PAGE, LIST);
            settled(LIST);

            routes(LIST, PAGE, DETAIL);
            drawnOver("a push of a third page slides it in over the second", DETAIL, PAGE);
            settled(DETAIL);

            routes(LIST);
            drawnOver("setRoutes with two fewer pages slides the top page off over the list", DETAIL, LIST);
            settled(LIST);

            // A pop during a push: the page the push was sliding over (still shown, offset) stays under the list.
            routes(LIST, PAGE);
            settled(PAGE);
            onMain(() -> {
                setRoutes(LIST, PAGE, DETAIL);
                setRoutes(LIST);
                order("a pop during a push slides the new page off over the list", DETAIL, LIST);
                order("a pop during a push keeps the page it covered under the list", LIST, PAGE);
            });
            settled(LIST);

            routes(LIST, PAGE);
            settled(PAGE);
            onMain(() -> {
                host.stack.pop();
                order("the back button slides the page off over the list", PAGE, LIST);
            });
            settled(LIST);
            result.putString("stream", "StackPopOrderRegression: PASS (push, pop, setRoutes shorter by two, pop during a push, back)\n");
        } catch (Throwable error) {
            result.putString("stream", "StackPopOrderRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (host != null) onMain(host::finish);
        }
        finish(status, result);
    }

    /** Sets the app's routes, as the core does for a push, a pop or `setRoutes`. */
    private void routes(Integer... screens) {
        onMain(() -> setRoutes(screens));
    }

    private void setRoutes(Integer... screens) {
        host.stack.screens.clear();
        host.stack.screens.addAll(Arrays.asList(screens));
        host.stack.popped.clear();
        host.stack.reconcile();
    }

    /** Right after the change, before any frame: `upper` is drawn over `lower`. */
    private void drawnOver(String what, int upper, int lower) {
        onMain(() -> order(what, upper, lower));
    }

    private void order(String what, int upper, int lower) {
        int u = host.stack.indexOfChild(host.screens[upper]), l = host.stack.indexOfChild(host.screens[lower]);
        require(u >= 0 && l >= 0, what + ": both pages are in the stack while it slides (" + u + ", " + l + ")");
        require(u > l, what + ": the page drawn on top is the wrong one (child " + u + " slides over " + l + ")");
    }

    /** Once the transition ends the pages that left are gone and `top`, drawn last, is shown in place. */
    private void settled(int top) throws Exception {
        await(() -> {
            int n = host.stack.getChildCount();
            return n == host.stack.screens.size() - host.stack.popped.size() && n > 0
                    && host.stack.getChildAt(n - 1) == host.screens[top]
                    && host.screens[top].getVisibility() == android.view.View.VISIBLE
                    && host.screens[top].getTranslationX() == 0;
        });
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

    /** A stack as the core builds one, with three pages it can show. */
    public static final class HostActivity extends Activity {
        NshView owner;
        StackBox stack;
        final StackBox.ScreenBox[] screens = new StackBox.ScreenBox[DETAIL + 1];

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            owner = new NshView(this);
            Mounter mounter = owner.mounter();
            FrameLayout root = new FrameLayout(this);
            stack = new StackBox(this, mounter, STACK);
            mounter.views.put(STACK, stack);
            root.addView(stack, new FrameLayout.LayoutParams(-1, -1));
            for (int id = LIST; id <= DETAIL; id++) {
                screens[id] = new StackBox.ScreenBox(this, mounter, id);
                mounter.views.put(id, screens[id]);
            }
            setContentView(root);
        }

        @Override protected void onDestroy() {
            if (owner != null) owner.destroy();
            super.onDestroy();
        }
    }
}
