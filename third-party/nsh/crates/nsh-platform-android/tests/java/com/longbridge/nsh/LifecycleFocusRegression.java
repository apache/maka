package com.longbridge.nsh;

import android.accessibilityservice.AccessibilityService;
import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Bundle;
import android.os.ParcelFileDescriptor;
import android.os.SystemClock;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.BooleanSupplier;

/**
 * `lifecycle()` follows the app's window focus on a resumed activity: inactive while the notification shade has the
 * focus, active again once it closes, and active throughout an alert or a menu of the app's own, whose windows take
 * the focus from the activity's.
 */
public final class LifecycleFocusRegression extends Instrumentation {
    private static final int DIALOG = 7;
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
            await("the view's window has the focus", () -> host.view.hasWindowFocus());
            settle();
            expect("resumed with the focus", 0);

            // The settled state never changes through an own window's hand-offs.
            AtomicInteger changes = new AtomicInteger();
            onMain(() -> AppFocus.FOCUS.listen(changes::incrementAndGet));
            // An alert, as `AlertDialog.show` makes it.
            AtomicReference<android.app.AlertDialog> alert = new AtomicReference<>();
            onMain(() -> {
                SystemUi.dialog(host.view.mounter(), DIALOG, "Title", "Message", true, false,
                        new String[] {"Cancel", "OK"}, new int[] {1, 0}, null, null, false, false);
                alert.set(host.view.mounter().dialogs.get(DIALOG));
                require(alert.get() != null && alert.get().isShowing(), "the alert did not show");
            });
            await("the alert has the focus", () -> alert.get().getWindow().getDecorView().hasWindowFocus()
                    && !host.view.hasWindowFocus());
            settle();
            expect("an alert of the app's own over the activity", 0);
            onMain(() -> alert.get().dismiss());
            await("the view's window has the focus back", () -> host.view.hasWindowFocus());
            settle();
            expect("the alert gone", 0);
            // A menu, as a menu button shows it.
            AtomicReference<SystemMenus.Popup> menu = new AtomicReference<>();
            onMain(() -> {
                java.util.Map<String, Object> item = new java.util.HashMap<>();
                item.put("id", "share");
                item.put("label", "Share");
                menu.set(SystemMenus.popup(host, false, host.view, android.view.Gravity.START, "Menu",
                        SystemMenus.parse(java.util.Collections.singletonList(item)), id -> {}));
                menu.get().show();
            });
            await("the menu has the focus", () -> !host.view.hasWindowFocus());
            settle();
            expect("a menu of the app's own over the activity", 0);
            onMain(() -> menu.get().dismiss());
            await("the view's window has the focus back", () -> host.view.hasWindowFocus());
            settle();
            expect("the menu gone", 0);
            require(changes.get() == 0, "the app's own windows changed its focus " + changes.get() + " times");

            // The notification shade takes the focus; the activity stays resumed.
            require(getUiAutomation().performGlobalAction(AccessibilityService.GLOBAL_ACTION_NOTIFICATIONS),
                    "the notification shade did not open");
            awaitLifecycle("the notification shade open", 1);
            require(host.resumed, "the activity was paused: the shade is to leave it resumed");
            shell("cmd statusbar collapse");
            awaitLifecycle("the notification shade closed", 0);
            result.putString("stream", "LifecycleFocusRegression: PASS (own alert and menu, notification shade)\n");
        } catch (Throwable error) {
            result.putString("stream", "LifecycleFocusRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
            try {
                shell("cmd statusbar collapse");
            } catch (Throwable ignored) {
                // Already failing.
            }
        } finally {
            if (host != null) onMain(host::finish);
        }
        finish(status, result);
    }

    /** The view's `lifecycle()` (0 active, 1 inactive, 2 background), as it publishes it. */
    private int lifecycle() throws Exception {
        java.lang.reflect.Field field = NshView.class.getDeclaredField("lifecycle");
        field.setAccessible(true);
        AtomicInteger value = new AtomicInteger();
        AtomicReference<Exception> failure = new AtomicReference<>();
        runOnMainSync(() -> {
            try {
                value.set(field.getInt(host.view));
            } catch (Exception e) {
                failure.set(e);
            }
        });
        if (failure.get() != null) throw failure.get();
        return value.get();
    }

    private void expect(String what, int want) throws Exception {
        int got = lifecycle();
        require(got == want, what + ": lifecycle " + got + ", expected " + want);
    }

    private void awaitLifecycle(String what, int want) throws Exception {
        long deadline = SystemClock.uptimeMillis() + 10000;
        while (lifecycle() != want) {
            if (SystemClock.uptimeMillis() > deadline) {
                throw new AssertionError(what + ": lifecycle " + lifecycle() + ", expected " + want);
            }
            Thread.sleep(50);
        }
    }

    /** Longer than the reports of a focus change take to settle. */
    private void settle() throws InterruptedException {
        waitForIdleSync();
        Thread.sleep(WindowFocus.SETTLE_MS * 3);
        waitForIdleSync();
    }

    private void shell(String command) throws Exception {
        ParcelFileDescriptor out = getUiAutomation().executeShellCommand(command);
        try (java.io.InputStream in = new ParcelFileDescriptor.AutoCloseInputStream(out)) {
            while (in.read() != -1) {
                // Drain: the command ends with its output.
            }
        }
    }

    private void await(String what, BooleanSupplier condition) throws Exception {
        long deadline = SystemClock.uptimeMillis() + 10000;
        AtomicBoolean done = new AtomicBoolean();
        do {
            onMain(() -> done.set(condition.getAsBoolean()));
            if (done.get()) return;
            Thread.sleep(20);
        } while (SystemClock.uptimeMillis() < deadline);
        throw new AssertionError(what + ": timed out");
    }

    private void onMain(Runnable action) {
        AtomicReference<Throwable> failure = new AtomicReference<>();
        runOnMainSync(() -> { try { action.run(); } catch (Throwable error) { failure.set(error); } });
        if (failure.get() != null) throw new AssertionError(failure.get());
    }

    private static void require(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    /** An activity showing an empty {@link NshView}. */
    public static final class HostActivity extends Activity {
        NshView view;
        volatile boolean resumed;

        @Override protected void onResume() {
            super.onResume();
            resumed = true;
        }

        @Override protected void onPause() {
            resumed = false;
            super.onPause();
        }

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            view = new NshView(this);
            setContentView(view);
        }

        @Override protected void onDestroy() {
            if (view != null) view.destroy();
            super.onDestroy();
        }
    }
}
