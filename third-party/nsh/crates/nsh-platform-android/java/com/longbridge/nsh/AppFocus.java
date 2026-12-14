package com.longbridge.nsh;

import android.os.Handler;
import android.os.Looper;
import android.view.View;
import android.view.ViewTreeObserver;

/**
 * The process's {@link WindowFocus}, on the main thread, and the reports of the app's windows to it: an
 * {@link NshView}'s reports itself, and an own window with no view of NSH's to report (an alert, a menu) is
 * {@link #watch}ed. Windows of an embedding app's own (its dialogs) are another window here.
 */
final class AppFocus {
    private static Handler handler;
    private static Runnable pending;
    static final WindowFocus FOCUS = new WindowFocus((ms, task) -> {
        if (handler == null) handler = new Handler(Looper.getMainLooper());
        if (pending != null) handler.removeCallbacks(pending);
        pending = task;
        handler.postDelayed(task, ms);
    });

    private AppFocus() {}

    /** Reports for the window `root` is in, while it is attached. */
    static void watch(View root) {
        ViewTreeObserver.OnWindowFocusChangeListener focus = has -> FOCUS.set(root, has);
        root.addOnAttachStateChangeListener(new View.OnAttachStateChangeListener() {
            @Override public void onViewAttachedToWindow(View v) {
                v.getViewTreeObserver().addOnWindowFocusChangeListener(focus);
                FOCUS.set(root, v.hasWindowFocus());
            }

            @Override public void onViewDetachedFromWindow(View v) {
                v.getViewTreeObserver().removeOnWindowFocusChangeListener(focus);
                FOCUS.set(root, false);
            }
        });
        if (root.isAttachedToWindow()) {
            root.getViewTreeObserver().addOnWindowFocusChangeListener(focus);
            FOCUS.set(root, root.hasWindowFocus());
        }
    }
}
