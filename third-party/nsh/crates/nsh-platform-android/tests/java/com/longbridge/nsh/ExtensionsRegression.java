package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Bundle;
import android.widget.FrameLayout;
import java.util.Map;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;

/** Native instrumentation: an app in the APK runs the extension it ships, with the extension's files (tests/extensions). */
public final class ExtensionsRegression extends Instrumentation {
    /** Starts the native regression on the instrumentation thread. */
    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    /** Runs the app of the APK and hears what its extension added. */
    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        HostActivity activity = null;
        try {
            Intent intent = new Intent(getTargetContext(), HostActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            activity = (HostActivity) startActivitySync(intent);
            waitForIdleSync();
            HostActivity host = activity;
            // The second start finds the extension installed, and its copy from the APK.
            Object said = null;
            for (int run = 0; run < 2; run++) said = launch(host);
            result.putString("stream", "ExtensionsRegression: PASS " + said + "\n");
        } catch (Throwable error) {
            result.putString("stream", "ExtensionsRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (activity != null) runOnMainSync(activity::finish);
        }
        finish(status, result);
    }

    /** Runs the app in a new surface until its extension's tool and picture show; what the app heard of them. */
    private Object launch(HostActivity host) throws Exception {
        CompletableFuture<Object> done = new CompletableFuture<>();
        runOnMainSync(() -> {
            if (host.surface != null) host.surface.destroy();
            host.root.removeAllViews();
            host.surface = new NshView(host);
            host.surface.setErrorListener(message -> done.completeExceptionally(new AssertionError(message)));
            host.surface.handle("done", (data, reply) -> done.complete(data));
            host.root.addView(host.surface, new FrameLayout.LayoutParams(-1, -1));
            host.surface.loadAssetBundle("nsh");
        });
        Map<?, ?> said = (Map<?, ?>) done.get(20, TimeUnit.SECONDS);
        require(said.get("error"), null);
        require(said.get("shipped"), "A tool from an extension: 128");
        require(said.get("installed"), "A tool installed later: 64");
        require(said.get("upgraded"), "A tool installed later: 32");
        return said;
    }

    private static void require(Object actual, Object expected) {
        if (!java.util.Objects.equals(actual, expected)) throw new AssertionError("read " + actual + ", expected " + expected);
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
