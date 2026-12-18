package com.longbridge.nsh;

import android.app.Activity;
import android.app.AlertDialog;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Bundle;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.EditText;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.BooleanSupplier;

/**
 * Native instrumentation: the button a remote's OK presses first in an alert is its last default button, or a cancel
 * button when none is default (a destructive main action), never the destructive one Android would pick. That holds
 * when the alert shows with keys and when it shows after touches, where no button has focus until the first key
 * moves focus into it. An alert with a text field keeps the field's focus.
 */
public final class AlertFocusRegression extends Instrumentation {
    private static final int DIALOG = 11;
    // `AlertButton` styles, as `SystemUi.dialog` takes them.
    private static final int DEFAULT = 0;
    private static final int CANCEL = 1;
    private static final int DESTRUCTIVE = 2;

    /** Starts the native regression on the instrumentation thread. */
    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        AtomicReference<Activity> current = new AtomicReference<>();
        try {
            Intent intent = new Intent(getTargetContext(), AppActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            Activity activity = startActivitySync(intent);
            current.set(activity);
            NshView view = viewOf(activity);
            await(() -> view.isAttachedToWindow() && view.getHeight() > 0);

            for (boolean touched : new boolean[] {false, true}) {
                // Two buttons: the default one is positive.
                check(view, touched, new String[] {"Close", "Try again"}, new int[] {CANCEL, DEFAULT},
                        AlertDialog.BUTTON_POSITIVE);
                // Three: the last default one, positive, over another default one.
                check(view, touched, new String[] {"Cancel", "Show steps", "Open settings"},
                        new int[] {CANCEL, DEFAULT, DEFAULT}, AlertDialog.BUTTON_POSITIVE);
                // A default button before a destructive one: negative, not the positive Delete.
                check(view, touched, new String[] {"Keep", "Delete"}, new int[] {DEFAULT, DESTRUCTIVE},
                        AlertDialog.BUTTON_NEGATIVE);
                // No default button: the cancel one, not the positive Delete.
                check(view, touched, new String[] {"Cancel", "Delete"}, new int[] {CANCEL, DESTRUCTIVE},
                        AlertDialog.BUTTON_NEGATIVE);
                // A default button over a later cancel one: neutral.
                check(view, touched, new String[] {"Keep", "Cancel", "Delete"},
                        new int[] {DEFAULT, CANCEL, DESTRUCTIVE}, AlertDialog.BUTTON_NEUTRAL);
                // Only the last three actions are buttons: the first default one is not.
                check(view, touched, new String[] {"Keep", "Cancel", "Delete", "Erase"},
                        new int[] {DEFAULT, CANCEL, DESTRUCTIVE, DESTRUCTIVE}, AlertDialog.BUTTON_NEUTRAL);
                // An empty label's button is hidden: the cancel one.
                check(view, touched, new String[] {"Cancel", "", "Delete"},
                        new int[] {CANCEL, DEFAULT, DESTRUCTIVE}, AlertDialog.BUTTON_NEUTRAL);
            }
            setInTouchMode(false);
            checkField(view);
            result.putString("stream",
                    "AlertFocusRegression: PASS (default, last default, destructive, after touches, text field)\n");
        } catch (Throwable error) {
            result.putString("stream", "AlertFocusRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            Activity activity = current.get();
            if (activity != null) onMain(activity::finish);
        }
        finish(status, result);
    }

    /**
     * Shows an alert of {@code texts} and {@code styles}, after touches when {@code touched} (then the first key moves
     * focus into it): {@code expected} has the focus.
     */
    private void check(NshView view, boolean touched, String[] texts, int[] styles, int expected) throws Exception {
        String name = String.join("/", texts) + (touched ? " after touches" : "");
        setInTouchMode(touched);
        AlertDialog alert = show(view, texts, styles, null);
        if (touched) {
            waitForIdleSync();
            onMain(() -> require(alert.getWindow().getDecorView().findFocus() == null,
                    name + ": a button has focus in touch mode"));
            sendKeyDownUpSync(android.view.KeyEvent.KEYCODE_DPAD_DOWN);
        }
        // Once the alert takes keys, not eventually: OK pressed now must press this button.
        waitForIdleSync();
        onMain(() -> {
            int[] which = {AlertDialog.BUTTON_POSITIVE, AlertDialog.BUTTON_NEGATIVE, AlertDialog.BUTTON_NEUTRAL};
            for (int w : which) {
                Button button = alert.getButton(w);
                boolean focused = button != null && button.isFocused();
                require(focused == (w == expected), name + ": button " + w + (focused ? " has" : " lacks") + " focus");
            }
        });
        close(view, alert);
    }

    /** An alert with a text field keeps the field's focus. */
    private void checkField(NshView view) throws Exception {
        AlertDialog alert = show(view, new String[] {"Cancel", "OK"}, new int[] {CANCEL, DEFAULT}, "");
        waitForIdleSync();
        onMain(() -> {
            EditText field = find(alert.getWindow().getDecorView());
            require(field != null && field.isFocused(), "text field: the field lost its focus");
            require(!alert.getButton(AlertDialog.BUTTON_POSITIVE).isFocused(), "text field: a button took the focus");
        });
        close(view, alert);
    }

    /** Shows an alert as `AlertDialog.show` makes it, and waits for its window's focus. */
    private AlertDialog show(NshView view, String[] texts, int[] styles, String input) throws Exception {
        AtomicReference<AlertDialog> shown = new AtomicReference<>();
        onMain(() -> {
            SystemUi.dialog(view.mounter(), DIALOG, "Title", "Message", true, false, texts, styles, input,
                    input == null ? null : "Name", false, false);
            shown.set(view.mounter().dialogs.get(DIALOG));
            require(shown.get() != null && shown.get().isShowing(), "the alert did not show");
        });
        AlertDialog alert = shown.get();
        await(() -> alert.getWindow().getDecorView().hasWindowFocus(), "the alert's window has no focus");
        return alert;
    }

    private void close(NshView view, AlertDialog alert) throws Exception {
        onMain(() -> SystemUi.closeDialog(view.mounter(), DIALOG));
        await(() -> !alert.isShowing() && view.hasWindowFocus(), "the alert did not close");
    }

    /** The running app's view of {@code activity}: its content. */
    private static NshView viewOf(Activity activity) {
        ViewGroup content = activity.findViewById(android.R.id.content);
        View child = content == null || content.getChildCount() == 0 ? null : content.getChildAt(0);
        require(child instanceof NshView, "the activity shows no NshView");
        return (NshView) child;
    }

    private static EditText find(View view) {
        if (view instanceof EditText) return (EditText) view;
        if (!(view instanceof ViewGroup)) return null;
        ViewGroup group = (ViewGroup) view;
        for (int i = 0; i < group.getChildCount(); i++) {
            EditText found = find(group.getChildAt(i));
            if (found != null) return found;
        }
        return null;
    }

    private void onMain(Runnable action) {
        AtomicReference<Throwable> failure = new AtomicReference<>();
        runOnMainSync(() -> {
            try { action.run(); }
            catch (Throwable error) { failure.set(error); }
        });
        if (failure.get() != null) throw new AssertionError(failure.get());
    }

    private void await(BooleanSupplier condition) throws Exception {
        await(condition, "native condition timed out");
    }

    private void await(BooleanSupplier condition, String message) throws Exception {
        long deadline = android.os.SystemClock.uptimeMillis() + 5000;
        AtomicBoolean done = new AtomicBoolean();
        do {
            onMain(() -> done.set(condition.getAsBoolean()));
            if (done.get()) return;
            Thread.sleep(20);
        } while (android.os.SystemClock.uptimeMillis() < deadline);
        throw new AssertionError(message);
    }

    private static void require(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }
}
