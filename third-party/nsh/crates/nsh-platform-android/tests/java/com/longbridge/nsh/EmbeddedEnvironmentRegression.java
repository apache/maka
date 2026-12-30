package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Build;
import android.os.Bundle;
import android.os.Looper;
import android.widget.FrameLayout;
import java.io.File;
import java.io.InputStream;
import java.nio.file.Files;
import java.util.Map;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;

/**
 * Native instrumentation: an app in a view added to a window already open reads the real system as it starts, and the
 * host hears the errors of the apps the view loads.
 */
public final class EmbeddedEnvironmentRegression extends Instrumentation {
    /** Starts the native regression on the instrumentation thread. */
    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    /** Adds a surface once the window has had its insets and layout, and takes what the app read. */
    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        HostActivity activity = null;
        try {
            Intent intent = new Intent(getTargetContext(), HostActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            activity = (HostActivity) startActivitySync(intent);
            waitForIdleSync();
            File files = getTargetContext().getFilesDir();
            for (String name : new String[] {"bundle.js", "capabilities.json"}) {
                try (InputStream asset = getTargetContext().getAssets().open(name)) {
                    Files.write(new File(files, name).toPath(), asset.readAllBytes());
                }
            }
            CompletableFuture<Object> read = new CompletableFuture<>();
            HostActivity host = activity;
            runOnMainSync(() -> {
                host.surface = new NshView(host);
                host.surface.setErrorListener(message -> read.completeExceptionally(new AssertionError(message)));
                host.surface.handle("platform", (data, reply) -> read.complete(data));
                host.root.addView(host.surface, new FrameLayout.LayoutParams(-1, -1));
                host.surface.loadBundleFile(new File(files, "bundle.js"));
            });
            Map<?, ?> platform = (Map<?, ?>) read.get(10, TimeUnit.SECONDS);
            boolean pad = getTargetContext().getResources().getConfiguration().smallestScreenWidthDp >= 600;
            require(platform.get("os"), "android");
            require(platform.get("version"), String.valueOf(Build.VERSION.SDK_INT));
            require(platform.get("idiom"), pad ? "pad" : "phone");
            checkErrors(host, files);
            result.putString("stream", "EmbeddedEnvironmentRegression: PASS " + platform + "\n");
        } catch (Throwable error) {
            result.putString("stream", "EmbeddedEnvironmentRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (activity != null) runOnMainSync(activity::finish);
        }
        finish(status, result);
    }

    /** Both error listeners hear an app that does not load, one that throws later and a bundle that is not there. */
    private void checkErrors(HostActivity host, File files) throws Exception {
        File load = new File(files, "throws-at-load.js");
        Files.write(load.toPath(), "throw new Error('at load');".getBytes("UTF-8"));
        File later = new File(files, "throws-later.js");
        String throwsLater = "function fail() { throw new Error('later'); }\nsetTimeout(fail, 0);";
        Files.write(later.toPath(), throwsLater.getBytes("UTF-8"));
        BlockingQueue<Object> heard = new LinkedBlockingQueue<>();
        runOnMainSync(() -> {
            host.surface.setErrorListener(message -> {
                requireMainThread();
                heard.add(message);
            });
            host.surface.setAppErrorListener(error -> {
                requireMainThread();
                heard.add(error);
                // A host falls back to another build from the listener.
                if ("Error: at load".equals(error.message)) host.surface.loadBundleFile(later);
            });
            host.surface.loadBundleFile(load);
        });
        requireError(heard, NshAppError.Kind.LOAD, true, "Error: at load");
        NshAppError thrown = requireError(heard, NshAppError.Kind.UNCAUGHT, false, "Error: later");
        if (thrown.stack == null || !thrown.stack.contains("at fail")) {
            throw new AssertionError("no stack: " + thrown.stack);
        }
        File missing = new File(files, "missing.js");
        runOnMainSync(() -> require(host.surface.loadBundleFile(missing), false));
        requireError(heard, NshAppError.Kind.LOAD, true, null);
    }

    /** The next error, which the text listener hears first; {@code message} null for any. */
    private static NshAppError requireError(BlockingQueue<Object> heard, NshAppError.Kind kind, boolean fatal,
            String message) throws InterruptedException {
        Object text = heard.poll(10, TimeUnit.SECONDS);
        Object typed = heard.poll(10, TimeUnit.SECONDS);
        if (!(typed instanceof NshAppError)) throw new AssertionError("heard " + text + ", then " + typed);
        NshAppError error = (NshAppError) typed;
        require(error.kind, kind);
        require(error.isFatal(), fatal);
        if (message != null) require(error.message, message);
        require(text, error.stack == null ? error.message : error.message + "\n" + error.stack);
        return error;
    }

    private static void requireMainThread() {
        if (Looper.myLooper() != Looper.getMainLooper()) throw new AssertionError("heard off the main thread");
    }

    private static void require(Object actual, Object expected) {
        if (!expected.equals(actual)) throw new AssertionError("read " + actual + ", expected " + expected);
    }

    /** A window open before the surface comes. */
    public static final class HostActivity extends Activity {
        FrameLayout root;
        NshView surface;

        /** Shows an empty window. */
        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            root = new FrameLayout(this);
            setContentView(root);
        }

        /** Releases the embedded native surface with its owner. */
        @Override protected void onDestroy() {
            if (surface != null) surface.destroy();
            super.onDestroy();
        }
    }
}
