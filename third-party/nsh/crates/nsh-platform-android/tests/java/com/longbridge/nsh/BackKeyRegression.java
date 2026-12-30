package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Build;
import android.os.Bundle;
import android.os.ParcelFileDescriptor;
import android.os.SystemClock;
import android.view.InputDevice;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.widget.EditText;
import android.widget.LinearLayout;
import java.util.List;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.BooleanSupplier;

/**
 * Back goes to the app while it wants Back and to the activity otherwise, press after press, with
 * {@code enableOnBackInvokedCallback} off (Back comes as a key) and on. With it off, the press after a back gesture did
 * nothing from Android 13 ({@code NshView.forgetBackKey}). Needs Android 9 or later and gesture
 * navigation.
 */
public final class BackKeyRegression extends Instrumentation {
    private static final int STACK = 2, LIST = 3, PAGE = 4, DETAIL = 5, MODAL = 6;

    /** How Back is pressed. */
    private enum Press {
        /** A swipe from the screen's edge. */
        GESTURE,
        KEY,
        /** A key held until it repeats. */
        HELD_KEY,
        /** A key made as the window makes a gesture's, sent the way a real key comes. */
        SYSTEM_KEY,
    }

    private HostActivity host;
    /** Back comes as a key. */
    private boolean keys;

    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        keys = !"true".equals(arguments.getString("callback")) || Build.VERSION.SDK_INT < 33;
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        try {
            Intent intent = new Intent(getTargetContext(), HostActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK).putExtra("callback", !keys);
            host = (HostActivity) startActivitySync(intent);
            await("the stacks are laid out", () -> host.first.stack.getWidth() > 0 && host.second.stack.getWidth() > 0);
            await("the window has the focus", () -> host.first.hasWindowFocus());
            checks();
            result.putString("stream", "BackKeyRegression: PASS\n");
        } catch (Throwable error) {
            result.putString("stream", "BackKeyRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (host != null) onMain(host::finish);
        }
        finish(status, result);
    }

    private void checks() throws Exception {
        for (View focus : new View[] {host.first, host.input}) {
            onMain(focus::requestFocus);
            String in = focus == host.input ? ", focus in the host" : ", focus in the view";
            for (Press before : Press.values()) {
                for (Press after : new Press[] {Press.KEY, Press.GESTURE}) {
                    push(host.first, PAGE);
                    press(before);
                    expect(before + " pops the page" + in, 1, 0);
                    press(after);
                    expect(after + " after " + before + " reaches the activity" + in, 1, 1);
                }
            }
        }

        push(host.first, PAGE);
        cancelledGesture();
        expect("a cancelled gesture goes nowhere", 2, 0);
        press(Press.GESTURE);
        expect("the next one pops the page", 1, 0);
        press(Press.KEY);
        expect("then the activity goes back", 1, 1);

        // The second gesture's key comes before the first one's was handled.
        if (keys && Build.VERSION.SDK_INT >= 33) {
            push(host.first, PAGE, DETAIL);
            onMain(() -> {
                windowBack();
                windowBack();
            });
            expect("two gestures at once pop two pages", 1, 0);
            press(Press.KEY);
            expect("then the activity goes back", 1, 1);
        }

        // The view on top of the other takes Back first; each forgets its own press.
        push(host.first, PAGE);
        push(host.second, PAGE);
        press(Press.GESTURE);
        press(Press.GESTURE);
        expect("each view pops its page", 1, 0);
        onMain(() -> require(host.second.screens() == 1, "the second view kept its page"));
        press(Press.KEY);
        expect("then the activity goes back", 1, 1);

        push(host.first, PAGE);
        ModalHost modal = modal();
        press(Press.GESTURE);
        await("a gesture closes the dialog", () -> !modal.shown() && host.first.hasWindowFocus());
        expect("and leaves the page", 2, 0);
        press(Press.GESTURE);
        expect("the next one pops the page", 1, 0);
        press(Press.KEY);
        expect("then the activity goes back", 1, 1);

        // Going back takes the view off the window.
        push(host.first, PAGE);
        onMain(() -> host.first.onBack = () -> ((ViewGroup) host.first.getParent()).removeView(host.first));
        press(Press.GESTURE);
        await("the view is gone", () -> host.first.getParent() == null);
        press(Press.KEY);
        expect("the activity goes back without the view", 1, 1);

        // Or closes the activity.
        push(host.second, PAGE);
        onMain(() -> host.second.onBack = host::finish);
        press(Press.GESTURE);
        await("the activity closes", () -> host.isDestroyed());
    }

    /** Shows {@code pages} over the list in {@code view}, with no press counted. */
    private void push(Surface view, int... pages) throws Exception {
        onMain(() -> {
            // The pages earlier presses popped may come back, as once the app took them out.
            view.stack.popped.clear();
            view.stack.screens.clear();
            view.stack.screens.add(LIST);
            view.stack.reconcile();
            for (int page : pages) {
                view.stack.screens.add(page);
                view.stack.reconcile();
            }
            view.mounter().updateBack();
            host.activityBacks = 0;
            host.activityKeys = 0;
        });
        await("the page settles", () -> view.stack.canPop() && view.screens() == pages.length + 1);
    }

    /** A dialog over the first view, as a batch shows one. */
    private ModalHost modal() throws Exception {
        AtomicReference<ModalHost> made = new AtomicReference<>();
        onMain(() -> {
            Mounter mounter = host.first.mounter();
            ModalHost modal = new ModalHost(host, mounter, MODAL);
            modal.animation = 2;
            modal.show();
            HostActivity.<ModalHost>list(mounter, "shownModals").add(modal);
            mounter.updateBack();
            made.set(modal);
        });
        await("the dialog has the focus", () -> made.get().window() != null && made.get().window().hasWindowFocus());
        return made.get();
    }

    private void press(Press how) throws Exception {
        int y = host.height / 2;
        switch (how) {
            case GESTURE:
                // With the callback the system may drop a gesture that follows another at once (seen on Android 14).
                if (!keys) Thread.sleep(1000);
                shell("input swipe 0 " + y + " " + host.width / 2 + " " + y + " 120");
                break;
            case KEY:
                shell("input keyevent BACK");
                break;
            case HELD_KEY:
                shell("input keyevent --longpress BACK");
                break;
            case SYSTEM_KEY:
                for (int action : new int[] {KeyEvent.ACTION_DOWN, KeyEvent.ACTION_UP}) {
                    long now = SystemClock.uptimeMillis();
                    KeyEvent event = new KeyEvent(now, now, action, KeyEvent.KEYCODE_BACK, 0, 0,
                            KeyCharacterMap.VIRTUAL_KEYBOARD, 0,
                            KeyEvent.FLAG_FROM_SYSTEM | KeyEvent.FLAG_VIRTUAL_HARD_KEY, InputDevice.SOURCE_KEYBOARD);
                    require(getUiAutomation().injectInputEvent(event, true), "the key was not sent");
                }
                break;
        }
    }

    /** The key the window makes of a back gesture, at once. */
    private void windowBack() {
        try {
            Object window = View.class.getMethod("getViewRootImpl").invoke(host.first);
            for (java.lang.reflect.Method method : window.getClass().getDeclaredMethods()) {
                // Android 13 and 14 send the two one by one.
                boolean both = method.getName().equals("injectBackKeyEvents");
                if (!both && !method.getName().equals("sendBackKeyEvent")) continue;
                Class<?>[] takes = method.getParameterTypes();
                method.setAccessible(true);
                if (both) {
                    method.invoke(window, false);
                    return;
                }
                if (takes.length != 1) continue;
                method.invoke(window, KeyEvent.ACTION_DOWN);
                method.invoke(window, KeyEvent.ACTION_UP);
                return;
            }
            throw new AssertionError("the window makes no back key");
        } catch (ReflectiveOperationException error) {
            throw new AssertionError(error);
        }
    }

    /** A back gesture the system takes away before the finger lets go. */
    private void cancelledGesture() throws Exception {
        int y = host.height / 2;
        shell("input motionevent DOWN 0 " + y);
        for (int x : new int[] {60, 150, 300}) shell("input motionevent MOVE " + x + " " + y);
        shell("input motionevent CANCEL 300 " + y);
    }

    /** What the presses did: the first view's screens left and the presses the activity got, and nothing more. */
    private void expect(String what, int screens, int activityBacks) throws Exception {
        BooleanSupplier done = () -> host.first.screens() == screens && host.activityBacks == activityBacks;
        try {
            await(what, done);
        } catch (AssertionError error) {
            throw new AssertionError(what + ": " + host.first.screens() + " screens instead of " + screens
                    + ", the activity got " + host.activityBacks + " presses instead of " + activityBacks);
        }
        Thread.sleep(100);
        onMain(() -> {
            require(done.getAsBoolean(), what + ": and then went back again");
            // A host may go back on the down: it hears nothing of a press the app takes.
            if (keys && activityBacks == 0) {
                require(host.activityKeys == 0, what + ": the activity heard " + host.activityKeys + " key events");
            }
        });
    }

    /** Runs {@code command} to its end. */
    private void shell(String command) throws Exception {
        ParcelFileDescriptor out = getUiAutomation().executeShellCommand(command);
        try (java.io.InputStream in = new ParcelFileDescriptor.AutoCloseInputStream(out)) {
            byte[] buffer = new byte[4096];
            while (in.read(buffer) >= 0) {}
        }
    }

    private void await(String what, BooleanSupplier condition) throws Exception {
        long deadline = SystemClock.uptimeMillis() + 3000;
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

    /** A view holding a stack, as the core builds one, with the pages it can show. */
    static final class Surface extends NshView {
        final StackBox stack;
        /** What the app does as it hears Back. */
        Runnable onBack;

        Surface(Activity activity) {
            super(activity);
            Mounter mounter = mounter();
            stack = new StackBox(activity, mounter, STACK);
            mounter.views.put(STACK, stack);
            HostActivity.<StackBox>list(mounter, "stacks").add(stack);
            addView(stack, new LayoutParams(-1, -1));
            for (int id = LIST; id <= DETAIL; id++) {
                StackBox.ScreenBox screen = new StackBox.ScreenBox(activity, mounter, id);
                screen.animation = 2;
                mounter.views.put(id, screen);
            }
        }

        /** The screens on the stack. */
        int screens() {
            int count = 0;
            for (int id : stack.screens) if (!stack.popped.contains(id)) count++;
            return count;
        }

        @Override public boolean handleBack() {
            boolean handled = super.handleBack();
            if (onBack != null) onBack.run();
            return handled;
        }
    }

    /** A host's own input above two views. */
    public static final class HostActivity extends Activity {
        Surface first, second;
        EditText input;
        volatile int width, height;
        /** The presses that reached the activity. */
        volatile int activityBacks;
        /** The back key's downs and ups that did. */
        volatile int activityKeys;

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            getWindow().setSoftInputMode(android.view.WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_HIDDEN);
            android.util.DisplayMetrics screen = new android.util.DisplayMetrics();
            getWindowManager().getDefaultDisplay().getRealMetrics(screen);
            width = screen.widthPixels;
            height = screen.heightPixels;
            if (getIntent().getBooleanExtra("callback", false)) {
                getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                        android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT, () -> activityBacks++);
            }
            first = new Surface(this);
            second = new Surface(this);
            input = new EditText(this);
            LinearLayout content = new LinearLayout(this);
            content.setOrientation(LinearLayout.VERTICAL);
            content.setFitsSystemWindows(true);
            content.addView(input, new LinearLayout.LayoutParams(-1, -2));
            content.addView(first, new LinearLayout.LayoutParams(-1, 0, 1));
            content.addView(second, new LinearLayout.LayoutParams(-1, 0, 1));
            setContentView(content);
        }

        /** The mounter's private list {@code name}. */
        @SuppressWarnings("unchecked")
        static <T> List<T> list(Mounter mounter, String name) {
            try {
                java.lang.reflect.Field field = Mounter.class.getDeclaredField(name);
                field.setAccessible(true);
                return (List<T>) field.get(mounter);
            } catch (ReflectiveOperationException error) {
                throw new AssertionError(error);
            }
        }

        @Override
        @SuppressWarnings("deprecation")
        public void onBackPressed() {
            activityBacks++;
        }

        @Override public boolean onKeyDown(int code, KeyEvent event) {
            if (code == KeyEvent.KEYCODE_BACK) activityKeys++;
            return super.onKeyDown(code, event);
        }

        @Override public boolean onKeyUp(int code, KeyEvent event) {
            if (code == KeyEvent.KEYCODE_BACK) activityKeys++;
            return super.onKeyUp(code, event);
        }

        @Override protected void onDestroy() {
            first.destroy();
            second.destroy();
            super.onDestroy();
        }
    }
}
