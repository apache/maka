package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Bundle;
import android.os.SystemClock;
import android.view.View;
import android.view.ViewGroup;
import android.widget.EditText;
import android.widget.ScrollView;
import java.io.File;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.concurrent.atomic.AtomicReference;

/**
 * An app that replaces another one in the same {@link NshView} (a reload, a signed package started in place) takes over
 * nothing from its views. Both count their node ids from the start, and no {@code DELETE} follows for the views of the
 * one that stopped: a view of the new app stood turned by the angle a spinner of the same id had stopped at, or faded,
 * or moved, until it was unmounted.
 *
 * <pre>
 * python3 crates/nsh-platform-android/tests/stopped-app/run.py
 * </pre>
 */
public final class StoppedAppRegression extends Instrumentation {
    private static final int ROUNDS = 5;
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
            File bundle = new File(getTargetContext().getFilesDir(), "bundle.js");
            try (InputStream asset = getTargetContext().getAssets().open("bundle.js")) {
                Files.copy(asset, bundle.toPath(), StandardCopyOption.REPLACE_EXISTING);
            }
            check("views", () -> views(bundle));
            check("page", () -> page(bundle));
            check("glide", () -> glide(bundle));
            check("back", () -> back(bundle));
            check("dialog", () -> dialog(bundle));
            check("focus", () -> focus(bundle));
            require(failures.length() == 0, failures.toString());
            result.putString("stream", "StoppedAppRegression: PASS\n");
        } catch (Throwable error) {
            result.putString("stream", "StoppedAppRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (host != null) onMain(host::finish);
        }
        finish(status, result);
    }

    private final StringBuilder failures = new StringBuilder();

    /** Runs one check, and goes on with the others when it fails. */
    private void check(String name, Runnable run) {
        try {
            run.run();
        } catch (AssertionError error) {
            Throwable why = error.getCause() != null ? error.getCause() : error;
            failures.append('\n').append(name).append(": ").append(why.getMessage());
        }
    }

    /** What moved the old app's views does not move the new one's. */
    private void views(File bundle) {
        for (int round = 0; round < ROUNDS; round++) {
            run(bundle, "moving");
            // Another moment of the turn each time.
            SystemClock.sleep(300 + round * 130);
            onMain(() -> require(moved(page()) > 20, "the views of the first app move"));
            run(bundle, "still");
            onMain(() -> require(moved(page()) == 0, moved(page()) + " views of the new app are turned, faded or moved"));
        }
    }

    /** The old page leaves the root as the new one comes. */
    private void page(File bundle) {
        run(bundle, "still");
        run(bundle, "still");
        onMain(() -> {
            int pages = host.app.mounter().root.getChildCount();
            require(pages == 1, pages + " pages are in the root");
        });
    }

    /** An old list that still glides, or is laid out again, moves none of the new app's views. */
    private void glide(File bundle) {
        for (int round = 0; round < ROUNDS; round++) {
            run(bundle, "glide");
            AtomicReference<ScrollView> list = new AtomicReference<>();
            onMain(() -> {
                list.set(list(page()));
                list.get().fling(9000);
            });
            SystemClock.sleep(150 + round * 60);
            int at = list.get().getScrollY();
            SystemClock.sleep(50);
            require(list.get().getScrollY() > at, "the list glides");
            run(bundle, "still");
            onMain(() -> require(moved(page()) == 0, moved(page()) + " views of the new app are moved by the gliding list"));
            onMain(() -> {
                // As a layout of the old list would.
                list.get().scrollBy(0, 40);
                require(moved(page()) == 0, moved(page()) + " views of the new app are moved by the old list");
            });
        }
    }

    /** The new app listens to the back button only when it asks to. */
    private void back(File bundle) {
        run(bundle, "listening");
        onMain(() -> require(host.app.mounter().listensToBack() && host.app.mounter().followsBack(), "the first app listens"));
        run(bundle, "still");
        onMain(() -> {
            require(!host.app.mounter().listensToBack(), "back still goes to listeners of the old app");
            require(!host.app.mounter().followsBack(), "the back gesture still goes to listeners of the old app");
        });
    }

    /** A dialog of the old app leaves nothing that follows its touches. */
    private void dialog(File bundle) {
        run(bundle, "still");
        int before = host.app.mounter().touchTrackers.size();
        run(bundle, "asking");
        SystemClock.sleep(500);
        require(host.app.mounter().touchTrackers.size() > before, "the dialog shows");
        List<String> blurs = blursOver(bundle, "still");
        int left = host.app.mounter().touchTrackers.size() - before;
        require(left == 0, left + " closed dialogs are still followed");
        require(blurs.isEmpty(), "the new app is sent the blur of the dialog's field: " + blurs);
    }

    /** The old app's field loses the focus with its page, and the new app is not told of it. */
    private void focus(File bundle) {
        run(bundle, "focused");
        SystemClock.sleep(500);
        onMain(() -> require(host.app.mounter().root.findFocus() instanceof EditText, "the field has the focus"));
        List<String> blurs = blursOver(bundle, "field");
        require(blurs.isEmpty(), "the new app is sent the old field's blur: " + blurs);
        onMain(() -> require(!host.app.mounter().root.hasFocus(), "the old field keeps the focus"));
    }

    /** Starts {@code page} in place of the app that runs: the blurs sent meanwhile. */
    private List<String> blursOver(File bundle, String page) {
        List<String> sent = new ArrayList<>();
        onMain(() -> host.app.mounter().sends = sent::add);
        run(bundle, page);
        SystemClock.sleep(300);
        onMain(() -> host.app.mounter().sends = null);
        sent.removeIf(what -> !what.startsWith("event ") || !what.endsWith(" " + Native.BLUR));
        return sent;
    }

    private static ScrollView list(View v) {
        if (v instanceof ScrollView) return (ScrollView) v;
        for (int i = 0; v instanceof ViewGroup && i < ((ViewGroup) v).getChildCount(); i++) {
            ScrollView found = list(((ViewGroup) v).getChildAt(i));
            if (found != null) return found;
        }
        return null;
    }

    /** Starts the app in place of the one that runs, and waits until it draws. */
    private void run(File bundle, String page) {
        AtomicReference<View> before = new AtomicReference<>();
        onMain(() -> {
            before.set(page());
            host.app.setParams(Collections.singletonMap("page", page));
            require(host.app.loadBundleFile(bundle), "the bundle loads");
        });
        long end = SystemClock.uptimeMillis() + 10_000;
        AtomicReference<View> now = new AtomicReference<>();
        do {
            require(SystemClock.uptimeMillis() < end, "the app draws");
            SystemClock.sleep(50);
            onMain(() -> now.set(page()));
        } while (now.get() == null || now.get() == before.get());
        waitForIdleSync();
        SystemClock.sleep(200);
    }

    /** The page of the app that runs: the last one in the root. */
    private View page() {
        ViewGroup root = host.app.mounter().root;
        return root.getChildCount() == 0 ? null : root.getChildAt(root.getChildCount() - 1);
    }

    /** How many views of {@code v}'s subtree are turned, scaled, faded or moved. */
    private static int moved(View v) {
        int n = v.getRotation() != 0 || v.getScaleX() != 1 || v.getScaleY() != 1 || v.getAlpha() != 1
                || v.getTranslationX() != 0 || v.getTranslationY() != 0 ? 1 : 0;
        if (v instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) v;
            for (int i = 0; i < group.getChildCount(); i++) n += moved(group.getChildAt(i));
        }
        return n;
    }

    private void onMain(Runnable action) {
        AtomicReference<Throwable> failure = new AtomicReference<>();
        runOnMainSync(() -> { try { action.run(); } catch (Throwable error) { failure.set(error); } });
        if (failure.get() != null) throw new AssertionError(failure.get());
    }

    private static void require(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    public static final class HostActivity extends Activity {
        NshView app;

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            app = new NshView(this);
            setContentView(app);
        }

        @Override protected void onDestroy() {
            if (app != null) app.destroy();
            super.onDestroy();
        }
    }
}
