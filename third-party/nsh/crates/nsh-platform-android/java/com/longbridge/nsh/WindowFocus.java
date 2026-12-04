package com.longbridge.nsh;

/**
 * Whether a window of the app has the input focus, as its windows report it ({@link AppFocus} reports for them):
 * `lifecycle()` is inactive while none has, as when the notification shade or a system dialog takes it, though the
 * activity stays resumed.
 *
 * The app's own windows take the focus from the activity's too (a modal, an alert, a menu), and the focus passes
 * between two of them as two reports (the one losing it, then the one getting it): a loss is decided once the
 * reports have settled ({@link #SETTLE_MS}), so neither an own window nor a hand-off makes the app inactive. A gain
 * is decided at once. Plain JDK, so its tests run without Android. Main thread only.
 */
final class WindowFocus {
    /** How long the reports of one focus change take to come, at most (ms). */
    static final long SETTLE_MS = 150;

    /** Runs a task after a delay, the last one asked for only. */
    interface Settle {
        void after(long ms, Runnable task);
    }

    /** The app's windows that have the focus, by what reports for them. */
    private final java.util.HashSet<Object> focused = new java.util.HashSet<>();
    /** What hears the settled state change. */
    private final java.util.ArrayList<Runnable> listeners = new java.util.ArrayList<>();
    private final Settle settle;
    /** The settled state: a window of the app has the focus. Until a window says otherwise, it has. */
    private boolean has = true;

    WindowFocus(Settle settle) {
        this.settle = settle;
    }

    /** The settled state: whether a window of the app has the focus. */
    boolean has() {
        return has;
    }

    /**
     * The window `key` reports for has the focus, or not. A report that agrees with what was reported changes
     * nothing, unless the state is not settled to it yet: the first report of a window without the focus, when no
     * window reported having it.
     */
    void set(Object key, boolean focus) {
        boolean changed = focus ? focused.add(key) : focused.remove(key);
        if (focus) {
            // Nothing to wait for: a window of the app has it.
            settled();
        } else if (changed || focused.isEmpty() == has) {
            settle.after(SETTLE_MS, this::settled);
        }
    }

    void listen(Runnable listener) {
        if (!listeners.contains(listener)) listeners.add(listener);
    }

    void unlisten(Runnable listener) {
        listeners.remove(listener);
    }

    private void settled() {
        boolean now = !focused.isEmpty();
        if (now == has) return;
        has = now;
        for (Runnable listener : new java.util.ArrayList<>(listeners)) listener.run();
    }

    /**
     * `lifecycle()`'s value (0 active, 1 inactive, 2 background) for an activity in `activity`'s state (0 resumed,
     * 1 paused or started again, 2 stopped) with the app's windows having the focus or not: a resumed activity none
     * of whose windows has the focus is inactive; a paused or stopped one stays as it is.
     */
    static int lifecycle(int activity, boolean focus) {
        return activity == 0 && !focus ? 1 : activity;
    }
}
