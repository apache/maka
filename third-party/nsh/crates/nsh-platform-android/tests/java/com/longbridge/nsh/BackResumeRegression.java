package com.longbridge.nsh;

import android.accessibilityservice.AccessibilityService;
import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Bundle;
import android.os.ParcelFileDescriptor;
import android.os.SystemClock;
import android.widget.FrameLayout;
import java.util.Arrays;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.BooleanSupplier;

/**
 * Back still pops a pushed page after the app comes back from the background (#6850). A stopped activity hides its
 * decor view, so a stack does not want Back while the app is away and a batch then (the lifecycle change re-renders)
 * takes the back callback off the window. Before the fix nothing registered it again as the activity started, so on
 * Android 13+ the next Back went to the activity and finished it with the page still on screen.
 */
public final class BackResumeRegression extends Instrumentation {
    private static final int STACK = 2, LIST = 3, PAGE = 4;
    private static final String HOST = "com.longbridge.nsh.backresumechecks/com.longbridge.nsh.BackResumeRegression$HostActivity";
    private HostActivity host;

    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        try {
            if (android.os.Build.VERSION.SDK_INT < 33) {
                // Below Android 13 Back comes as a key, and the view asks the stack when it arrives.
                result.putString("stream", "BackResumeRegression: PASS (skipped below API 33)\n");
                finish(status, result);
                return;
            }
            Intent intent = new Intent(getTargetContext(), HostActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            host = (HostActivity) startActivitySync(intent);
            await("the stack is laid out", () -> host.stack.getWidth() > 0);
            await("the window has the focus", () -> host.view.hasWindowFocus());
            onMain(() -> {
                host.stack.screens.addAll(Arrays.asList(LIST, PAGE));
                host.stack.reconcile();
            });
            await("the page settles", () -> host.screens[PAGE].getVisibility() == android.view.View.VISIBLE
                    && host.screens[PAGE].getTranslationX() == 0 && host.stack.canPop());
            await("a pushed page takes Back", this::registered);

            require(getUiAutomation().performGlobalAction(AccessibilityService.GLOBAL_ACTION_HOME), "Home did not go");
            await("the activity stops", () -> host.stopped);
            // A batch while the app is away (the lifecycle change re-renders): the hidden stack does not want Back.
            onMain(() -> {
                host.view.mounter().updateBack();
                require(!registered(), "a stopped activity's hidden stack still takes Back");
            });

            // Back from Recents: the same activity, the same page, no batch.
            shell("am start -W --activity-reorder-to-front -n " + HOST);
            await("the activity is back", () -> !host.stopped && host.view.hasWindowFocus());
            await("the page still shown takes Back again", this::registered);
            onMain(() -> require(host.view.mounter().wantsBack(), "the page shown does not want Back"));
            result.putString("stream", "BackResumeRegression: PASS (pushed page takes Back, released while stopped, taken again on return)\n");
        } catch (Throwable error) {
            result.putString("stream", "BackResumeRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (host != null) onMain(host::finish);
        }
        finish(status, result);
    }

    /** Whether the view's back callback is registered with its window. */
    private boolean registered() {
        try {
            java.lang.reflect.Field field = NshView.class.getDeclaredField("backDispatcher");
            field.setAccessible(true);
            return field.get(host.view) != null;
        } catch (ReflectiveOperationException error) {
            throw new AssertionError(error);
        }
    }

    private void shell(String command) throws Exception {
        ParcelFileDescriptor out = getUiAutomation().executeShellCommand(command);
        try (java.io.InputStream in = new ParcelFileDescriptor.AutoCloseInputStream(out)) {
            byte[] buffer = new byte[4096];
            while (in.read(buffer) >= 0) {}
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
        throw new AssertionError("timed out: " + what);
    }

    private void onMain(Runnable action) {
        AtomicReference<Throwable> failure = new AtomicReference<>();
        runOnMainSync(() -> { try { action.run(); } catch (Throwable error) { failure.set(error); } });
        if (failure.get() != null) throw new AssertionError(failure.get());
    }

    private static void require(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    /** A view holding a stack, as the core builds one, with two pages it can show. */
    public static final class HostActivity extends Activity {
        NshView view;
        StackBox stack;
        volatile boolean stopped;
        final StackBox.ScreenBox[] screens = new StackBox.ScreenBox[PAGE + 1];

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            view = new NshView(this);
            Mounter mounter = view.mounter();
            stack = new StackBox(this, mounter, STACK);
            mounter.views.put(STACK, stack);
            try {
                java.lang.reflect.Field stacks = Mounter.class.getDeclaredField("stacks");
                stacks.setAccessible(true);
                @SuppressWarnings("unchecked")
                java.util.List<StackBox> list = (java.util.List<StackBox>) stacks.get(mounter);
                list.add(stack);
            } catch (ReflectiveOperationException error) {
                throw new AssertionError(error);
            }
            view.addView(stack, new FrameLayout.LayoutParams(-1, -1));
            for (int id = LIST; id <= PAGE; id++) {
                screens[id] = new StackBox.ScreenBox(this, mounter, id);
                mounter.views.put(id, screens[id]);
            }
            setContentView(view);
        }

        @Override protected void onStart() {
            super.onStart();
            stopped = false;
        }

        @Override protected void onStop() {
            stopped = true;
            super.onStop();
        }

        @Override protected void onDestroy() {
            if (view != null) view.destroy();
            super.onDestroy();
        }
    }
}
