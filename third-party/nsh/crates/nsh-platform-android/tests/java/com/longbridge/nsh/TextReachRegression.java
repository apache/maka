package com.longbridge.nsh;

import android.accessibilityservice.AccessibilityServiceInfo;
import android.app.Activity;
import android.app.Instrumentation;
import android.app.UiAutomation;
import android.content.Intent;
import android.os.Bundle;
import android.os.SystemClock;
import android.text.Spanned;
import android.text.style.ClickableSpan;
import android.view.View;
import android.view.accessibility.AccessibilityEvent;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityWindowInfo;
import java.io.File;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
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
 * A text that changes tells services, once each time in a live region.
 * The links in a text are its spans, and open one by one.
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
            tellsOfChanges(automation);
            reusesRowsQuietly(automation);
            opensLinks(automation);
            readsInlineViews(automation);
            result.putString("stream", "TextReachRegression: PASS (app text, button, modal text, menu buttons, changes, links, inline views)\n");
        } catch (Throwable error) {
            result.putString("stream", "TextReachRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (modal[0] != null) onMain(modal[0]::dismiss);
            if (host != null) onMain(host::finish);
        }
        finish(status, result);
    }

    /** A text that changes says so: a live region by an event of its own, and a node read again has the new text. */
    private static void tellsOfChanges(UiAutomation automation) throws Exception {
        List<String> live = liveTexts(automation);
        find(automation, "Saved 0");
        find(automation, "Sent 0");
        for (int i = 1; i <= 2; i++) {
            require(find(automation, "Save").performAction(AccessibilityNodeInfo.ACTION_CLICK), "Save took no click");
            find(automation, "Saved " + i);
            find(automation, "Sent " + i);
        }
        SystemClock.sleep(300);
        automation.setOnAccessibilityEventListener(null);
        require(live.equals(Arrays.asList("Saved 1", "Saved 2")), "the live region's changes are sent as " + live);
    }

    /** A list's row that shows another item is no change of its live text; the item's own change is. */
    private static void reusesRowsQuietly(UiAutomation automation) throws Exception {
        List<String> live = liveTexts(automation);
        find(automation, "Row 0 read 0");
        // The label is on the list's box; the scroll view in it takes the scrolls.
        AccessibilityNodeInfo rows = find(automation, "Rows");
        while (!rows.isScrollable()) {
            require(rows.getChildCount() > 0, "the list has nothing to scroll");
            rows = rows.getChild(0);
        }
        for (int i = 0; i < 12; i++) {
            require(rows.performAction(AccessibilityNodeInfo.ACTION_SCROLL_FORWARD), "the list took no scroll");
            SystemClock.sleep(400);
        }
        require(node(automation, "Row 0 read 0") == null, "the list did not scroll");
        String scrolled = "scrolling " + live;
        live.clear();
        for (String to : new String[] {"Jump", "Back", "Jump"}) {
            require(find(automation, to).performAction(AccessibilityNodeInfo.ACTION_CLICK), to + " took no click");
            find(automation, to.equals("Jump") ? "Row 300 read 0" : "Row 0 read 0");
            SystemClock.sleep(300);
        }
        String jumped = "jumping " + live;
        require(scrolled.endsWith("[]") && jumped.endsWith("[]"), "rows shown again speak: " + scrolled + ", " + jumped);
        require(find(automation, "Read").performAction(AccessibilityNodeInfo.ACTION_CLICK), "Read took no click");
        find(automation, "Row 300 read 1");
        SystemClock.sleep(300);
        automation.setOnAccessibilityEventListener(null);
        require(live.contains("Row 300 read 1") && live.contains("In 300 read 1"), "a row's own change is sent as " + live);
    }

    /** The texts of the changes live regions send from now on, a view's of what is in it. */
    private static List<String> liveTexts(UiAutomation automation) {
        List<String> live = Collections.synchronizedList(new ArrayList<>());
        automation.setOnAccessibilityEventListener(event -> {
            AccessibilityNodeInfo source = event.getSource();
            if (event.getEventType() == AccessibilityEvent.TYPE_WINDOW_CONTENT_CHANGED && source != null
                    && source.getLiveRegion() == View.ACCESSIBILITY_LIVE_REGION_POLITE) {
                boolean view = source.getText() == null && source.getChildCount() > 0;
                live.add(String.valueOf((view ? source.getChild(0) : source).getText()));
            }
        });
        return live;
    }

    /** Each link of a text is a span a screen reader opens; a click on a text opens the only link in it. */
    private static void opensLinks(UiAutomation automation) throws Exception {
        AccessibilityNodeInfo two = find(automation, "Read the terms and the policy first.");
        requireStop(two, "a text with links");
        require(!two.isClickable(), "a click on a text with two links would open neither");
        Spanned text = (Spanned) two.getText();
        ClickableSpan[] links = text.getSpans(0, text.length(), ClickableSpan.class);
        require(links.length == 2, "a screen reader finds two links, found " + links.length);
        for (ClickableSpan link : links) {
            String name = text.subSequence(text.getSpanStart(link), text.getSpanEnd(link)).toString();
            require(name.equals("the terms") || name.equals("the policy"), "a link is \"" + name + "\"");
            link.onClick(null);
            find(automation, "Opened " + name);
        }
        AccessibilityNodeInfo one = find(automation, "See the help.");
        require(one.isClickable(), "a click on a text with one link opens it");
        require(one.performAction(AccessibilityNodeInfo.ACTION_CLICK), "the text took no click");
        find(automation, "Opened the help");
        AccessibilityNodeInfo own = find(automation, "Take one or two.");
        require(own.isClickable(), "a text's own activate action is not offered");
        require(own.performAction(AccessibilityNodeInfo.ACTION_CLICK), "the text with an action took no click");
        find(automation, "Opened both");
    }

    /** A text is read with the words of the views in it, as they are now, and its links are where they are after them. */
    private static void readsInlineViews(UiAutomation automation) throws Exception {
        AccessibilityNodeInfo node = find(automation, "Paid 2 of 3 times, see pinned the bill.");
        require(node(automation, "2 of 3") != null, "the text's inline view is no element");
        Spanned text = (Spanned) node.getText();
        ClickableSpan link = text.getSpans(0, text.length(), ClickableSpan.class)[0];
        String name = text.subSequence(text.getSpanStart(link), text.getSpanEnd(link)).toString();
        require(name.equals("the bill"), "the link after the inline views is \"" + name + "\"");
        require(find(automation, "Save").performAction(AccessibilityNodeInfo.ACTION_CLICK), "Save took no click");
        find(automation, "Paid 3 of 3 times, see pinned the bill.");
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
