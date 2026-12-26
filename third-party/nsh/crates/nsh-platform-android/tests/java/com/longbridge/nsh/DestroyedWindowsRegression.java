package com.longbridge.nsh;

import android.app.Activity;
import android.app.Dialog;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Bundle;
import android.os.SystemClock;
import android.view.View;
import android.view.inspector.WindowInspector;
import android.widget.LinearLayout;
import java.io.File;
import java.io.InputStream;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.function.BooleanSupplier;

/**
 * An {@link NshView} destroyed with an alert or a menu open takes it off the screen, whether its activity goes on or the
 * window it was in goes at once; the menu of another view in the activity stays.
 */
public final class DestroyedWindowsRegression extends Instrumentation {
    private HostActivity host;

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
            Intent intent = new Intent(getTargetContext(), HostActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            host = (HostActivity) startActivitySync(intent);
            NshView first = add(null), second = add(null);

            openMenu(first);
            runOnMainSync(second::destroy);
            SystemClock.sleep(500);
            if (windows() != 2) failures.append("the menu of a view closed with another view\n");
            runOnMainSync(first::destroy);
            closed("the menu", failures);

            NshView alerting = add(null);
            runOnMainSync(() -> SystemUi.dialog(alerting.mounter(), 7, "Title", "Message", true, false,
                    new String[] {"OK"}, new int[] {0}, null, null, false, false));
            await(() -> windows() == 2, "no alert");
            runOnMainSync(alerting::destroy);
            closed("the alert", failures);
            // One that failed stays: off, so that it does not count below.
            runOnMainSync(() -> {
                if (TestAgent.shownDialog != null) TestAgent.shownDialog.dismiss();
            });

            Dialog[] dialog = new Dialog[1];
            runOnMainSync(() -> dialog[0] = new Dialog(host, android.R.style.Theme_Material_Light_NoActionBar));
            NshView inDialog = add(dialog[0]);
            openMenu(inDialog);
            runOnMainSync(() -> {
                inDialog.destroy();
                dialog[0].dismiss();
            });
            closed("the menu over a dialog that goes at once", failures);
            if (failures.length() > 0) throw new AssertionError("\n" + failures);
            result.putString("stream", "DestroyedWindowsRegression: PASS (menu, another view's menu, alert, in a dialog)\n");
        } catch (Throwable error) {
            result.putString("stream", "DestroyedWindowsRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (host != null) runOnMainSync(host::finish);
        }
        finish(status, result);
    }

    /** A view that shows the app: in the activity, or in {@code dialog}. */
    private NshView add(Dialog dialog) throws Exception {
        NshView[] added = new NshView[1];
        runOnMainSync(() -> {
            NshView app = added[0] = new NshView(dialog != null ? dialog.getContext() : host);
            if (dialog != null) {
                dialog.setContentView(app);
                dialog.show();
            } else {
                host.root.addView(app, new LinearLayout.LayoutParams(-1, 0, 1));
            }
            app.loadBundleFile(new File(getTargetContext().getFilesDir(), "bundle.js"));
        });
        await(() -> menuButton(added[0]) != null && added[0].hasWindowFocus(), "no app");
        return added[0];
    }

    private void openMenu(NshView app) throws Exception {
        int before = windows();
        View button = menuButton(app);
        runOnMainSync(button::performClick);
        await(() -> windows() == before + 1, "no menu");
        // Its entrance ends.
        SystemClock.sleep(500);
    }

    /** Only the activity's window is left. */
    private void closed(String what, StringBuilder failures) {
        long end = SystemClock.uptimeMillis() + 3000;
        while (windows() != 1) {
            if (SystemClock.uptimeMillis() > end) {
                failures.append(what).append(" stayed\n");
                return;
            }
            SystemClock.sleep(30);
        }
    }

    private int windows() {
        int[] count = new int[1];
        runOnMainSync(() -> count[0] = WindowInspector.getGlobalWindowViews().size());
        return count[0];
    }

    private View menuButton(NshView app) {
        View[] found = new View[1];
        runOnMainSync(() -> {
            ArrayList<View> views = new ArrayList<>();
            app.findViewsWithText(views, "Menu", View.FIND_VIEWS_WITH_CONTENT_DESCRIPTION);
            for (View v : views) if (v.isClickable()) found[0] = v;
        });
        return found[0];
    }

    private static void await(BooleanSupplier done, String otherwise) {
        long end = SystemClock.uptimeMillis() + 10_000;
        while (!done.getAsBoolean()) {
            if (SystemClock.uptimeMillis() > end) throw new AssertionError(otherwise);
            SystemClock.sleep(30);
        }
    }

    /** Shows its views one below another. */
    public static final class HostActivity extends Activity {
        LinearLayout root;

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            root = new LinearLayout(this);
            root.setOrientation(LinearLayout.VERTICAL);
            setContentView(root);
        }
    }
}
