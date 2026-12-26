package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.graphics.Bitmap;
import android.os.Bundle;
import android.widget.FrameLayout;
import java.io.File;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.file.Files;
import java.util.Map;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;

/** Native instrumentation: a Rust component runs a mini app in an {@code AppView} of its own (tests/app-view). */
public final class AppViewRegression extends Instrumentation {
    /** How often the mini app said it still runs. */
    private static native int ticks();

    /** Starts the native regression on the instrumentation thread. */
    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    /** Opens the mini app, takes its host call's round trip and closes it. */
    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        HostActivity activity = null;
        try {
            Intent intent = new Intent(getTargetContext(), HostActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            activity = (HostActivity) startActivitySync(intent);
            waitForIdleSync();
            File outer = copy("outer"), mini = copy("mini");
            CompletableFuture<Object> greeted = new CompletableFuture<>();
            HostActivity host = activity;
            runOnMainSync(() -> {
                host.surface = new NshView(host);
                host.surface.setErrorListener(message -> greeted.completeExceptionally(new AssertionError(message)));
                host.surface.handle("greeted", (data, reply) -> greeted.complete(data));
                host.root.addView(host.surface, new FrameLayout.LayoutParams(-1, -1));
                host.surface.loadBundleFile(outer);
                host.surface.send("open", mini.getPath());
            });
            Map<?, ?> said = (Map<?, ?>) greeted.get(10, TimeUnit.SECONDS);
            require(said.get("text"), "hello mini app, from Rust");
            require(said.get("locale"), "fr-FR");
            require(((Number) said.get("fontScale")).doubleValue(), 1.5);
            // The card is above the system bars: the insets are the component's own.
            require(((Number) said.get("bottom")).doubleValue(), 24.0);
            Thread.sleep(500);
            Bitmap screen = getUiAutomation().takeScreenshot();
            try (OutputStream out = Files.newOutputStream(new File(getTargetContext().getFilesDir(), "screen.png").toPath())) {
                screen.compress(Bitmap.CompressFormat.PNG, 100, out);
            }
            if (ticks() == 0) throw new AssertionError("the mini app does not tick");

            // Dropping the AppView with its component stops the mini app.
            runOnMainSync(() -> host.surface.send("close", null));
            Thread.sleep(1000);
            int closed = ticks();
            Thread.sleep(500);
            require(ticks(), closed);
            result.putString("stream", "AppViewRegression: PASS " + said + "\n");
        } catch (Throwable error) {
            result.putString("stream", "AppViewRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (activity != null) runOnMainSync(activity::finish);
        }
        finish(status, result);
    }

    /** The bundle of {@code app}, out of the APK. */
    private File copy(String app) throws Exception {
        File dir = new File(getTargetContext().getFilesDir(), app);
        Files.createDirectories(dir.toPath());
        for (String name : new String[] {"bundle.js", "capabilities.json"}) {
            try (InputStream asset = getTargetContext().getAssets().open(app + "/" + name)) {
                Files.write(new File(dir, name).toPath(), asset.readAllBytes());
            }
        }
        return new File(dir, "bundle.js");
    }

    private static void require(Object actual, Object expected) {
        if (!expected.equals(actual)) throw new AssertionError("got " + actual + ", expected " + expected);
    }

    /** The window of the app around. */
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
