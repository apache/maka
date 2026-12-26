package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Bundle;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.inspector.WindowInspector;
import java.io.File;
import java.io.InputStream;
import java.nio.file.Files;
import java.util.List;
import java.util.function.BooleanSupplier;

/**
 * Native instrumentation: the system bars a host hid stay hidden while a dialog or an alert of NSH's is over it, also
 * once the appearance changes, and the ones it shows stay shown. The bars follow the window with the focus. A dialog
 * that sets its own `statusBar` has it.
 */
public final class DialogBarsRegression extends Instrumentation {
    private static final int STATUS = WindowInsets.Type.statusBars();
    private static final int NAVIGATION = WindowInsets.Type.navigationBars();

    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        StringBuilder failures = new StringBuilder();
        try {
            for (String name : new String[] {"bundle.js", "capabilities.json"}) {
                try (InputStream asset = getTargetContext().getAssets().open(name)) {
                    Files.write(new File(getTargetContext().getFilesDir(), name).toPath(), asset.readAllBytes());
                }
            }
            check("nothing hidden", 0, failures);
            check("status bar hidden", STATUS, failures);
            check("navigation bar hidden", NAVIGATION, failures);
            check("both hidden", STATUS | NAVIGATION, failures);
            if (failures.length() > 0) throw new AssertionError("\n" + failures);
            result.putString("stream", "DialogBarsRegression: PASS (dialog, new appearance, alert, own status bar)\n");
        } catch (Throwable error) {
            result.putString("stream", "DialogBarsRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        }
        finish(status, result);
    }

    private void check(String host, int hidden, StringBuilder failures) throws Exception {
        Intent intent = new Intent(getTargetContext(), HostActivity.class);
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        HostActivity activity = (HostActivity) startActivitySync(intent);
        try {
            NshView app = activity.surface;
            await(() -> app.hasWindowFocus() && app.getChildCount() > 0, host + ": no app");
            runOnMainSync(() -> {
                WindowInsetsController bars = activity.getWindow().getInsetsController();
                bars.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
                bars.hide(hidden);
            });
            await(() -> hidden(app) == hidden, host + ": the host's own bars");

            app.send("open", "plain");
            View dialog = shown(app, host + ": no dialog");
            expect(hidden, dialog, host + ", dialog", failures);
            int behavior = dialog.getWindowInsetsController().getSystemBarsBehavior();
            if (hidden != 0 && behavior != WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE) {
                failures.append(host).append(", dialog: a swipe shows the bars for good\n");
            }
            app.send("dark", null);
            expect(hidden, dialog, host + ", dialog in the new appearance", failures);
            app.send("open", "");
            closed(app, host + ": the dialog stayed");
            expect(hidden, app, host + ", dialog closed", failures);

            runOnMainSync(() -> SystemUi.dialog(app.mounter(), 7, "Title", "Message", true, false,
                    new String[] {"OK"}, new int[] {0}, null, null, false, false));
            expect(hidden, shown(app, host + ": no alert"), host + ", alert", failures);
            runOnMainSync(() -> TestAgent.shownDialog.dismiss());
            closed(app, host + ": the alert stayed");

            app.send("open", "shown");
            expect(hidden & ~STATUS, shown(app, host + ": no second dialog"), host + ", own status bar", failures);
        } finally {
            runOnMainSync(activity::finish);
            waitForIdleSync();
        }
    }

    /** Once the bars have settled, `hidden` is what they are over `window`. */
    private static void expect(int hidden, View window, String what, StringBuilder failures) throws Exception {
        Thread.sleep(800);
        int is = hidden(window);
        if (is != hidden) failures.append(what).append(": ").append(name(is)).append(" hidden, not ")
                .append(name(hidden)).append('\n');
    }

    private static int hidden(View window) {
        WindowInsets insets = window.getRootWindowInsets();
        return (insets.isVisible(STATUS) ? 0 : STATUS) | (insets.isVisible(NAVIGATION) ? 0 : NAVIGATION);
    }

    private static String name(int bars) {
        return bars == 0 ? "none" : bars == STATUS ? "status" : bars == NAVIGATION ? "navigation" : "both";
    }

    /** The window over the app's, with the focus. */
    private static View shown(NshView app, String otherwise) throws Exception {
        View[] top = new View[1];
        await(() -> {
            List<View> windows = WindowInspector.getGlobalWindowViews();
            top[0] = windows.get(windows.size() - 1);
            return top[0] != app.getRootView() && top[0].hasWindowFocus();
        }, otherwise);
        return top[0];
    }

    private static void closed(NshView app, String otherwise) throws Exception {
        await(() -> app.hasWindowFocus() && WindowInspector.getGlobalWindowViews().size() == 1, otherwise);
    }

    private static void await(BooleanSupplier done, String otherwise) throws Exception {
        long end = System.currentTimeMillis() + 10_000;
        while (!done.getAsBoolean()) {
            if (System.currentTimeMillis() > end) throw new AssertionError(otherwise);
            Thread.sleep(30);
        }
    }

    /** A host with the app in its window. */
    public static final class HostActivity extends Activity {
        NshView surface;

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            surface = new NshView(this);
            setContentView(surface);
            surface.loadBundleFile(new File(getFilesDir(), "bundle.js"));
        }

        @Override protected void onDestroy() {
            surface.destroy();
            super.onDestroy();
        }
    }
}
