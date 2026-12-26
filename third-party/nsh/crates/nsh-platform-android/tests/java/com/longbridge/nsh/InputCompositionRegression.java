package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Bundle;
import android.text.InputType;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.widget.FrameLayout;
import java.util.concurrent.atomic.AtomicReference;

/**
 * Native instrumentation: an input whose look changes while an input method composes in it (a field that turns red as
 * its text changes) keeps the composition, and still takes the changes its keyboard depends on.
 */
public final class InputCompositionRegression extends Instrumentation {
    /** Starts the native regression on the instrumentation thread. */
    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    /** Composes through the field's own input connection, as an input method does. */
    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        HostActivity activity = null;
        try {
            Intent intent = new Intent(getTargetContext(), HostActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            activity = (HostActivity) startActivitySync(intent);
            HostActivity host = activity;
            onMain(() -> {
                for (boolean multiline : new boolean[] {false, true}) composes(host, multiline);
                changesType(host);
            });
            result.putString("stream", "InputCompositionRegression: PASS\n");
        } catch (Throwable error) {
            result.putString("stream", "InputCompositionRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (activity != null) {
                HostActivity host = activity;
                onMain(host::finish);
            }
        }
        finish(status, result);
    }

    private static void composes(HostActivity host, boolean multiline) {
        InputBox input = input(host);
        configure(input, 0xff000000, false, multiline, true);
        InputConnection method = input.edit.onCreateInputConnection(new EditorInfo());
        method.setComposingText("ni", 1);
        configure(input, 0xffff0000, false, multiline, true);
        String was = multiline ? "a multiline input" : "an input";
        check(BaseInputConnection.getComposingSpanStart(input.edit.getText()) == 0, was + " lost its composition");
        method.setComposingText("nih", 1);
        method.commitText("\u4f60", 1);
        check(input.edit.getText().toString().equals("\u4f60"), was + " holds " + input.edit.getText());
        check(input.edit.getCurrentTextColor() == 0xffff0000, was + " kept its color");
    }

    /** What the keyboard depends on still changes, and stays through later updates. */
    private static void changesType(HostActivity host) {
        InputBox input = input(host);
        configure(input, 0xff000000, false, false, true);
        input.setValue("secret", 0);
        configure(input, 0xff000000, true, false, true);
        for (int color : new int[] {0xff000000, 0xffff0000}) {
            configure(input, color, true, false, true);
            check((input.edit.getInputType() & InputType.TYPE_MASK_VARIATION) == InputType.TYPE_TEXT_VARIATION_PASSWORD
                    && input.edit.getTransformationMethod() instanceof android.text.method.PasswordTransformationMethod, "a secure input shows its text");
        }
        for (int color : new int[] {0xff000000, 0xffff0000}) {
            configure(input, color, false, false, false);
            check(input.edit.getKeyListener() == null, "a read-only input edits");
        }
        for (int color : new int[] {0xff000000, 0xffff0000}) {
            configure(input, color, false, true, true);
            check(input.edit.getKeyListener() != null && !input.edit.isSingleLine(), "a multiline input stayed read-only");
        }
    }

    private static InputBox input(HostActivity host) {
        InputBox input = new InputBox(host, host.surface.mounter(), 1000);
        host.root.addView(input, new FrameLayout.LayoutParams(-1, 200));
        return input;
    }

    private static void configure(InputBox input, int color, boolean secure, boolean multiline, boolean editable) {
        input.configure(16, 400, false, color, null, 0, 0, "", false, 0, secure, 0, 0, 0, true, multiline, -1, editable,
                false, false, false, 0, false, 0, multiline ? 2 : 1, false, null, null);
    }

    private static void check(boolean holds, String message) {
        if (!holds) throw new AssertionError(message);
    }

    private void onMain(Runnable action) {
        AtomicReference<Throwable> failure = new AtomicReference<>();
        runOnMainSync(() -> {
            try { action.run(); }
            catch (Throwable error) { failure.set(error); }
        });
        if (failure.get() != null) throw new AssertionError(failure.get());
    }

    /** The activity the inputs are shown in, over a surface. */
    public static final class HostActivity extends Activity {
        NshView surface;
        FrameLayout root;

        /** Shows the surface, whose mounter the inputs belong to. */
        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            root = new FrameLayout(this);
            surface = new NshView(this);
            root.addView(surface, new FrameLayout.LayoutParams(-1, -1));
            setContentView(root);
        }

        /** Releases the native surface with its owner. */
        @Override protected void onDestroy() {
            surface.destroy();
            super.onDestroy();
        }
    }
}
