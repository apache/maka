package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Build;
import android.os.Bundle;
import android.widget.FrameLayout;
import java.io.File;
import java.io.InputStream;
import java.nio.file.Files;
import java.util.Map;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;

/** Native instrumentation: an app in a view added to a window already open reads the real system as it starts. */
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
            result.putString("stream", "EmbeddedEnvironmentRegression: PASS " + platform + "\n");
        } catch (Throwable error) {
            result.putString("stream", "EmbeddedEnvironmentRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (activity != null) runOnMainSync(activity::finish);
        }
        finish(status, result);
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
