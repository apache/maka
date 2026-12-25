package com.longbridge.nsh;

import android.app.Activity;
import android.app.Dialog;
import android.app.Instrumentation;
import android.content.Context;
import android.content.Intent;
import android.graphics.Bitmap;
import android.os.Bundle;
import android.view.View;
import android.view.WindowManager;
import android.view.inspector.WindowInspector;
import java.io.File;
import java.io.InputStream;
import java.nio.file.Files;
import java.util.List;
import java.util.function.BooleanSupplier;

/**
 * Native instrumentation: the windows NSH shows over a host's window that forbids screenshots
 * ({@code FLAG_SECURE}) forbid them too, a dialog, an alert and a menu, whether the window is an activity's or a
 * dialog's; over any other window they do not.
 */
public final class DialogSecureRegression extends Instrumentation {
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
            check(false, false, failures);
            check(true, false, failures);
            check(false, true, failures);
            check(true, true, failures);
            checkEarly(failures);
            if (failures.length() > 0) throw new AssertionError("\n" + failures);
            result.putString("stream",
                    "DialogSecureRegression: PASS (dialog, alert, menu; in an activity, in a dialog; before its window)\n");
        } catch (Throwable error) {
            result.putString("stream", "DialogSecureRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        }
        finish(status, result);
    }

    /** NSH in an activity, or in a dialog of the host's ({@code inDialog}), that window secure or not. */
    private void check(boolean secure, boolean inDialog, StringBuilder failures) throws Exception {
        String at = (secure ? "secure " : "plain ") + (inDialog ? "dialog: " : "activity: ");
        Intent intent = new Intent(getTargetContext(), HostActivity.class);
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        intent.putExtra("secure", secure).putExtra("dialog", inDialog);
        HostActivity host = (HostActivity) startActivitySync(intent);
        try {
            NshView app = host.surface;
            await(() -> app.isAttachedToWindow() && app.hasWindowFocus() && menuButton(app) != null, at + "no app");
            int before = windows().size();

            app.send("open", true);
            await(() -> windows().size() > before, at + "no dialog");
            // Its entrance ends, and it is on screen.
            Thread.sleep(700);
            expect(secure, at + "the dialog", failures);
            app.send("open", false);
            await(() -> windows().size() == before, at + "the dialog stayed");

            runOnMainSync(() -> SystemUi.dialog(app.mounter(), 7, "Title", "Message", true, false,
                    new String[] {"OK"}, new int[] {0}, null, null, false, false));
            await(() -> windows().size() > before, at + "no alert");
            Thread.sleep(700);
            expect(secure, at + "the alert", failures);
            runOnMainSync(() -> TestAgent.shownDialog.dismiss());
            await(() -> windows().size() == before && app.hasWindowFocus(), at + "the alert stayed");

            View button = menuButton(app);
            runOnMainSync(button::performClick);
            await(() -> windows().size() > before, at + "no menu");
            Thread.sleep(700);
            // A popup of the app's window, whose surface it is under: the system leaves it out with that one.
            if (inScreenshot(top()) == secure) failures.append(at).append("the menu: screenshot\n");
        } finally {
            // The menu first: its window is not the activity's to take.
            runOnMainSync(() -> {
                if (SystemMenus.open != null) SystemMenus.open.dismiss();
                host.finish();
            });
            // The next case counts windows, and a phone takes these off a while later.
            await(() -> windows().isEmpty(), at + "its windows stayed");
        }
    }

    /** Shown as the activity is made, before its window is, as the ones an activity made again shows anew. */
    private void checkEarly(StringBuilder failures) throws Exception {
        Intent intent = new Intent(getTargetContext(), HostActivity.class);
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        intent.putExtra("secure", true).putExtra("early", true);
        Activity host = startActivitySync(intent);
        try {
            await(() -> TestAgent.shownDialog.getWindow().getDecorView().hasWindowFocus(), "early: no alert");
            int flags = TestAgent.shownDialog.getWindow().getAttributes().flags;
            if ((flags & WindowManager.LayoutParams.FLAG_SECURE) == 0) failures.append("early: the alert is not secure\n");
        } finally {
            runOnMainSync(() -> {
                TestAgent.shownDialog.dismiss();
                host.finish();
            });
            await(() -> windows().isEmpty(), "early: its windows stayed");
        }
    }

    /** The window shown last is secure, and a screenshot leaves it out, or neither. */
    private void expect(boolean secure, String what, StringBuilder failures) {
        View window = top();
        WindowManager.LayoutParams at = (WindowManager.LayoutParams) window.getLayoutParams();
        boolean is = (at.flags & WindowManager.LayoutParams.FLAG_SECURE) != 0;
        if (is != secure) failures.append(what).append(is ? " is secure\n" : " is not secure\n");
        boolean seen = inScreenshot(window);
        if (seen == secure) failures.append(what).append(seen ? " is in a screenshot\n" : " is not in a screenshot\n");
    }

    private static View top() {
        List<View> windows = windows();
        return windows.get(windows.size() - 1);
    }

    private static List<View> windows() {
        return WindowInspector.getGlobalWindowViews();
    }

    private View menuButton(NshView app) {
        View[] found = new View[1];
        runOnMainSync(() -> {
            java.util.ArrayList<View> views = new java.util.ArrayList<>();
            app.findViewsWithText(views, "Menu", View.FIND_VIEWS_WITH_CONTENT_DESCRIPTION);
            for (View v : views) if (v.isClickable()) found[0] = v;
        });
        return found[0];
    }

    /** Whether a screenshot has anything but black in the middle of {@code window}, clear of the system bars. */
    private boolean inScreenshot(View window) {
        Bitmap shot = getUiAutomation().takeScreenshot();
        if (shot == null) return false;
        Bitmap pixels = shot.copy(Bitmap.Config.ARGB_8888, false);
        int[] at = new int[2];
        window.getLocationOnScreen(at);
        int w = window.getWidth(), h = window.getHeight();
        for (int y = at[1] + h / 4; y < at[1] + h * 3 / 4; y += 4) {
            for (int x = at[0] + w / 4; x < at[0] + w * 3 / 4; x += 4) {
                if ((pixels.getPixel(x, y) & 0xffffff) != 0) return true;
            }
        }
        return false;
    }

    private static void await(BooleanSupplier done, String otherwise) throws Exception {
        long end = System.currentTimeMillis() + 10_000;
        while (!done.getAsBoolean()) {
            if (System.currentTimeMillis() > end) throw new AssertionError(otherwise);
            Thread.sleep(30);
        }
    }

    /** Shows the app in its window, or in a dialog over it. */
    public static final class HostActivity extends Activity {
        NshView surface;
        private Dialog dialog;

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            boolean secure = getIntent().getBooleanExtra("secure", false);
            boolean inDialog = getIntent().getBooleanExtra("dialog", false);
            if (inDialog) dialog = new Dialog(this, android.R.style.Theme_Material_Light_NoActionBar);
            Context context = inDialog ? dialog.getContext() : this;
            if (secure) {
                (inDialog ? dialog.getWindow() : getWindow()).addFlags(WindowManager.LayoutParams.FLAG_SECURE);
            }
            surface = new NshView(context);
            if (inDialog) {
                dialog.setContentView(surface);
                dialog.show();
            } else {
                setContentView(surface);
            }
            if (getIntent().getBooleanExtra("early", false)) {
                SystemUi.dialog(surface.mounter(), 8, "Title", "Message", true, false, new String[] {"OK"},
                        new int[] {0}, null, null, false, false);
            }
            surface.loadBundleFile(new File(getFilesDir(), "bundle.js"));
        }

        @Override protected void onDestroy() {
            surface.destroy();
            if (dialog != null) dialog.dismiss();
            super.onDestroy();
        }
    }
}
