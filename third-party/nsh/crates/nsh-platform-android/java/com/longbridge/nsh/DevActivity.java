package com.longbridge.nsh;

import android.app.Activity;
import android.os.Build;
import android.os.Bundle;

/**
 * The development host: runs the app served by `nsh dev` (`nsh run --target
 * android` passes the server URL as the `url` extra). With a `package` extra
 * (a `.nshpkg` path on the device) and `root` (a root public key, base64;
 * comma-separated for several) it verifies and runs that signed package as an
 * embedding app would; its trust state lives in the cache directory. Each
 * {@code nsh.env.<name>} string extra sets the variable {@code <name>} in this
 * process's environment before the app starts: the variables of the app's
 * {@code capabilities.process.env} the CLI passes, which the app reads in
 * {@code process.env}. Only this host, which only the CLI installs, applies
 * them: a packaged app's activity is exported, and any app could start it
 * with extras.
 */
public final class DevActivity extends Activity {
    private NshView view;
    private NshTrust trust;
    private final SamsungPen samsungPen = new SamsungPen();

    /** Created by the system from the manifest. */
    public DevActivity() {}

    /** What the activity made again for a configuration change takes over: the running app. */
    private static final class Kept {
        final NshView view;
        final NshTrust trust;

        Kept(NshView view, NshTrust trust) {
            this.view = view;
            this.trust = trust;
        }
    }

    /** The S Pen's side button on Samsung devices, as the standard stylus button ({@link SamsungPen}). */
    @Override
    public boolean dispatchTouchEvent(android.view.MotionEvent e) {
        return samsungPen.dispatch(e, super::dispatchTouchEvent);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        edgeToEdge(this);
        // Made again for a configuration change (as AppActivity): the app keeps running.
        Object last = getLastNonConfigurationInstance();
        if (last instanceof Kept) {
            Kept kept = (Kept) last;
            view = kept.view;
            trust = kept.trust;
            view.enterActivity(this);
            return;
        }
        // Before the view starts the engine, whose `process.env` reads this
        // process's environment.
        applyEnv(getIntent().getExtras());
        boolean trace = getIntent().getBooleanExtra("trace", false);
        // A test session's app (`nsh test --target android`) keeps its data
        // in a directory of its own, empty when it is launched and kept when
        // Android restores the activity (`state`) after its process was killed.
        String data = getIntent().getStringExtra("dataDir");
        if (data != null) {
            java.io.File dir = TestData.open(new java.io.File(getCacheDir(), "nsh-test"), data, state != null);
            // Its caches too (downloaded images): the app starts with none.
            view = new NshView(new android.content.MutableContextWrapper(this), trace, dir, new java.io.File(dir, "cache"));
        } else {
            view = new NshView(new android.content.MutableContextWrapper(this), trace);
        }
        // An app on its own, not a module embedded in another app: no limits.
        view.useStandaloneLimits();
        view.ownSystemBars();
        view.setMediaSessionEnabled(true);
        setContentView(view);
        // A recreated activity's intent was handed in already, also by a process that is gone.
        if (state == null) {
            // The CLI's launch (its `url` or `package`) is no notification's press: its extras are the CLI's.
            if (!getIntent().hasExtra("url") && !getIntent().hasExtra("package")) {
                view.handleNotificationIntent(getIntent());
            }
            view.handleUrlSchemeIntent(getIntent());
        }
        String pkg = getIntent().getStringExtra("package");
        if (pkg != null) {
            trust = new NshTrust(new java.io.File(getCacheDir(), "nsh-trust"));
            String roots = getIntent().getStringExtra("root");
            if (roots != null) {
                for (String root : roots.split(",")) trust.addRoot(root);
            }
            try {
                view.runPackage(trust.openPackage(new java.io.File(pkg)));
            } catch (NshPackage.RefusedException e) {
                view.reportLoadError(e.getMessage());
            }
            return;
        }
        String url = getIntent().getStringExtra("url");
        view.connectDevServer(url != null ? url : "ws://127.0.0.1:8790/ws");
    }

    /** Sets each {@code nsh.env.<name>} string extra as the variable {@code <name>}. */
    static void applyEnv(Bundle extras) {
        if (extras == null) return;
        for (String key : extras.keySet()) {
            if (!key.startsWith("nsh.env.")) continue;
            String value = extras.getString(key);
            if (value == null) continue;
            String name = key.substring("nsh.env.".length());
            try {
                android.system.Os.setenv(name, value, true);
            } catch (android.system.ErrnoException e) {
                android.util.Log.w("nsh", "cannot set " + name + ": " + e.getMessage());
            }
        }
    }

    /** A notification pressed, or a URL opened, while this activity is in its task. */
    @Override
    protected void onNewIntent(android.content.Intent intent) {
        super.onNewIntent(intent);
        if (view != null) {
            view.handleNotificationIntent(intent);
            view.handleUrlSchemeIntent(intent);
        }
    }

    /** Android 12 and older: the app gets the back button first. */
    @Override
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        if (view == null || !view.handleBack()) super.onBackPressed();
    }

    /** The running app, for the activity made again ({@link #onCreate}). */
    @Override
    public Object onRetainNonConfigurationInstance() {
        return view != null && view.canMove() ? new Kept(view, trust) : null;
    }

    @Override
    protected void onDestroy() {
        if (isChangingConfigurations() && view.canMove()) {
            view.leaveActivity();
        } else {
            view.destroy();
            if (trust != null) trust.close();
        }
        super.onDestroy();
    }

    @Override
    public void onConfigurationChanged(android.content.res.Configuration config) {
        super.onConfigurationChanged(config);
        systemBars(this);
        if (view != null) view.mounter().applySystemBars();
    }

    /** Draw behind the system bars: the app gets them as `safeArea()`. */
    static void edgeToEdge(Activity activity) {
        WindowSetup.apply(activity);
        systemBars(activity);
    }

    /** Dark system bar icons in light mode, light ones in dark mode (the system's, until the app sets its own). */
    static void systemBars(Activity activity) {
        int night = activity.getResources().getConfiguration().uiMode
                & android.content.res.Configuration.UI_MODE_NIGHT_MASK;
        systemBars(activity, night == android.content.res.Configuration.UI_MODE_NIGHT_YES);
    }

    /**
     * A color window background as dark as the {@code dark} content: the system reads it, not the app's
     * appearance, to force light navigation bars (dark buttons) on Android 15+ ({@link ScreenTheme#windowBackground}).
     */
    static void windowBackground(Activity activity, boolean dark) {
        if (activity == null) return;
        android.view.Window window = activity.getWindow();
        // Only a color background forces the bars; a launch screen color that already matches stays.
        android.graphics.drawable.Drawable background = window.getDecorView().getBackground();
        if (!(background instanceof android.graphics.drawable.ColorDrawable)) return;
        int color = ((android.graphics.drawable.ColorDrawable) background).getColor();
        int wanted = ScreenTheme.windowBackground(color, dark);
        if (wanted != color) window.setBackgroundDrawable(new android.graphics.drawable.ColorDrawable(wanted));
    }

    /** Light system bar icons over {@code dark} content, dark ones over light. */
    static void systemBars(Activity activity, boolean dark) {
        if (activity == null) return;
        // Creates the decor view, which owns the insets controller.
        activity.getWindow().getDecorView();
        if (Build.VERSION.SDK_INT >= 30) {
            android.view.WindowInsetsController c = activity.getWindow().getInsetsController();
            if (c == null) return;
            int light = android.view.WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                    | android.view.WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
            c.setSystemBarsAppearance(dark ? 0 : light, light);
        } else {
            // Both bars, as above: the navigation bar's buttons are drawn
            // over the app (edge to edge), so they follow its mode too.
            int light = LegacySystemBars.LIGHT_BARS;
            LegacySystemBars.setLightBars(activity.getWindow().getDecorView(), dark ? 0 : light, light);
        }
    }
}
