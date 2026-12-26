package com.longbridge.nsh;

import android.accessibilityservice.AccessibilityServiceInfo;
import android.app.Activity;
import android.app.Instrumentation;
import android.app.UiAutomation;
import android.content.Intent;
import android.os.Bundle;
import android.os.SystemClock;
import android.view.View;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityWindowInfo;
import java.io.File;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.BooleanSupplier;

/**
 * A plain text (no press handler, no `focusable`) is a screen reader stop of its own, in the app's
 * view and in a modal's window, as a `TextView` is (#6959). TalkBack folds a node that only speaks
 * into its nearest actionable (focusable or clickable) ancestor; the view that holds the keyboard
 * focus when no input does (`NshView`, a modal's container) is focusable, so in the tree TalkBack
 * reads it was every text's ancestor: touching a text focused the whole window and next-item never
 * reached a text. The holder stays focusable but is out of that tree; a button stays a stop.
 *
 * In an app run by its engine (tests/text-reach/App.tsx), a {@code MenuButton} that needs no view for
 * itself is a stop, its content is not read a second time, and what is beside it stays in the tree.
 */
public final class TextReachRegression extends Instrumentation {
    private static final int TEXT = 9301, BUTTON = 9302, MODAL = 9303, MODAL_TEXT = 9304;
    /** `ModalHost.animation`. */
    private static final int ANIMATION_NONE = 2;

    private HostActivity host;

    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        ModalHost[] modal = new ModalHost[1];
        try {
            UiAutomation automation = getUiAutomation();
            // Only the nodes important for accessibility, as TalkBack sees them.
            AccessibilityServiceInfo info = automation.getServiceInfo();
            info.flags &= ~AccessibilityServiceInfo.FLAG_INCLUDE_NOT_IMPORTANT_VIEWS;
            info.flags |= AccessibilityServiceInfo.FLAG_RETRIEVE_INTERACTIVE_WINDOWS;
            automation.setServiceInfo(info);
            Intent intent = new Intent(getTargetContext(), HostActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            host = (HostActivity) startActivitySync(intent);
            await(() -> host.text.getWidth() > 0 && host.owner.hasWindowFocus(), "the app's view never laid out");
            waitForIdleSync();

            AtomicBoolean holds = new AtomicBoolean();
            onMain(() -> holds.set(host.owner.isFocusable() && host.owner.isFocusableInTouchMode()));
            require(holds.get(), "the app's view must still hold the keyboard focus");
            AccessibilityNodeInfo text = find(automation, "plain text");
            requireStop(text, "the app's text");
            requireStop(find(automation, "a button"), "the app's button");
            require(text.isClickable() == false && text.isFocusable() == false, "the text must not be actionable");

            onMain(() -> {
                Mounter mounter = host.owner.mounter();
                modal[0] = new ModalHost(host, mounter, MODAL);
                modal[0].animation = ANIMATION_NONE;
                TextBox inside = new TextBox(host, mounter, MODAL_TEXT);
                inside.setContentDescription("modal text");
                frame(inside, 1);
                modal[0].root.addView(inside);
                modal[0].show();
            });
            View window = modal[0].window();
            require(window != null, "the modal's window did not show");
            await(() -> window.getWidth() > 0 && window.hasWindowFocus(), "the modal's window never laid out");
            onMain(() -> {
                Box.Frame root = Box.frame(modal[0].root);
                root.right = window.getWidth();
                root.bottom = window.getHeight();
                modal[0].root.requestLayout();
            });
            waitForIdleSync();
            requireStop(find(automation, "modal text"), "the modal's text");
            onMain(modal[0]::dismiss);
            modal[0] = null;

            File bundle = copyApp();
            AtomicReference<String> failure = new AtomicReference<>();
            onMain(() -> {
                host.app = new NshView(host);
                host.app.setErrorListener(failure::set);
                host.setContentView(host.app);
                host.app.loadBundleFile(bundle);
            });
            for (String label : new String[] {"Sort", "Filter", "Beside the menus"}) {
                try {
                    requireStop(find(automation, label), label);
                } catch (AssertionError error) {
                    throw new AssertionError(error.getMessage() + ", app error: " + failure.get(), error);
                }
            }
            for (String content : new String[] {"By name", "Unread only"}) {
                require(node(automation, content) == null, "a menu button's content is read beside it: " + content);
            }
            result.putString("stream", "TextReachRegression: PASS (app text, button, modal text, menu buttons)\n");
        } catch (Throwable error) {
            result.putString("stream", "TextReachRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (modal[0] != null) onMain(modal[0]::dismiss);
            if (host != null) onMain(host::finish);
        }
        finish(status, result);
    }

    /** The app's bundle, out of the APK. */
    private File copyApp() throws Exception {
        File bundle = new File(getTargetContext().getFilesDir(), "bundle.js");
        try (InputStream asset = getTargetContext().getAssets().open("bundle.js")) {
            Files.copy(asset, bundle.toPath(), StandardCopyOption.REPLACE_EXISTING);
        }
        return bundle;
    }

    /** The node labeled {@code label} in any of the app's windows, once it shows. */
    private static AccessibilityNodeInfo find(UiAutomation automation, String label) throws Exception {
        long deadline = SystemClock.uptimeMillis() + 5000;
        do {
            AccessibilityNodeInfo found = node(automation, label);
            if (found != null) return found;
            Thread.sleep(50);
        } while (SystemClock.uptimeMillis() < deadline);
        throw new AssertionError("no node for " + label);
    }

    /** The node labeled {@code label} showing now (null: none). */
    private static AccessibilityNodeInfo node(UiAutomation automation, String label) {
        for (AccessibilityWindowInfo window : automation.getWindows()) {
            AccessibilityNodeInfo found = within(window.getRoot(), label);
            if (found != null) return found;
        }
        return null;
    }

    /**
     * The node labeled {@code label} at or under {@code node}, child by child as a screen reader goes:
     * {@code findAccessibilityNodeInfosByText} searches the views, and finds one its parent leaves out.
     */
    private static AccessibilityNodeInfo within(AccessibilityNodeInfo node, String label) {
        if (node == null) return null;
        if (label.contentEquals(node.getText() == null ? "" : node.getText())
                || label.contentEquals(node.getContentDescription() == null ? "" : node.getContentDescription())) {
            return node;
        }
        for (int i = 0; i < node.getChildCount(); i++) {
            AccessibilityNodeInfo found = within(node.getChild(i), label);
            if (found != null) return found;
        }
        return null;
    }

    /**
     * Requires TalkBack to stop on {@code node}: none of its ancestors is actionable, so it is not
     * read as part of one (TalkBack's `AccessibilityNodeInfoUtils.isAccessibilityFocusable`).
     */
    private static void requireStop(AccessibilityNodeInfo node, String what) {
        require(node.isVisibleToUser(), what + " is not visible to the screen reader");
        for (AccessibilityNodeInfo at = node.getParent(); at != null; at = at.getParent()) {
            require(!at.isFocusable() && !at.isClickable() && !at.isLongClickable(),
                    what + " is read only as part of its actionable ancestor " + at.getClassName()
                            + " (focusable " + at.isFocusable() + ", clickable " + at.isClickable() + ")");
        }
    }

    /** Places {@code box} in row {@code row} of 48 dp rows, 24 dp in. */
    private static void frame(View box, int row) {
        float density = box.getResources().getDisplayMetrics().density;
        Box.Frame frame = Box.frame(box);
        frame.left = Math.round(24 * density);
        frame.right = Math.round(280 * density);
        frame.top = Math.round(row * 48 * density);
        frame.bottom = frame.top + Math.round(32 * density);
    }

    private void await(BooleanSupplier condition, String message) throws Exception {
        long deadline = SystemClock.uptimeMillis() + 10000;
        AtomicBoolean done = new AtomicBoolean();
        do {
            onMain(() -> done.set(condition.getAsBoolean()));
            if (done.get()) return;
            Thread.sleep(20);
        } while (SystemClock.uptimeMillis() < deadline);
        throw new AssertionError(message);
    }

    private void onMain(Runnable action) {
        AtomicReference<Throwable> failure = new AtomicReference<>();
        runOnMainSync(() -> {
            try { action.run(); }
            catch (Throwable error) { failure.set(error); }
        });
        if (failure.get() != null) throw new AssertionError(failure.get());
    }

    private static void require(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    /** The app's view: a plain text and a button (focusable and clickable, as a pressable is) under the root. */
    public static final class HostActivity extends Activity {
        NshView owner;
        TextBox text;
        /** The app run by its engine, in place of {@link #owner} once the test loads it. */
        NshView app;

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            owner = new NshView(this);
            // No engine: the test mounts the views itself.
            owner.destroy();
            Mounter mounter = owner.mounter();
            text = new TextBox(this, mounter, TEXT);
            text.setContentDescription("plain text");
            frame(text, 2);
            mounter.root.addView(text);
            Box button = new Box(this, mounter, BUTTON);
            button.setContentDescription("a button");
            button.setFocusable(true);
            button.setClickable(true);
            button.setOnClickListener(v -> {});
            frame(button, 3);
            mounter.root.addView(button);
            setContentView(owner);
        }

        @Override protected void onDestroy() {
            if (owner != null) owner.destroy();
            if (app != null) app.destroy();
            super.onDestroy();
        }
    }
}
