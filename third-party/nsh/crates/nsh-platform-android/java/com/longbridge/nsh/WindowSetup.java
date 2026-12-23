package com.longbridge.nsh;

import android.app.Activity;
import android.os.Build;

/**
 * What an activity's window takes so the app draws edge to edge, as data
 * testable on the plain JDK: {@link DevActivity#edgeToEdge} applies it,
 * the JDK tests pin it. The window's flags are Android's, but which of
 * them the app needs is a decision — the system's translucent scrim over
 * a transparent navigation bar and the short-edge cutout inset both take
 * drawing room the app's own `safeArea()` already reports to it.
 */
final class WindowSetup {

    private WindowSetup() {}

    /**
     * Whether the navigation bar's contrast enforcement is turned off.
     * With three-button navigation the system lays a translucent scrim
     * over a transparent navigation bar (API 29+): a band across the
     * bottom of the app, in a colour that is not the app's. The app
     * paints that strip itself (`safeArea().bottom`), as it does with
     * gesture navigation; dialogs do the same (`ModalHost`).
     */
    static boolean navigationBarContrastEnforced(int sdkInt) {
        return false;
    }

    /** Whether {@code sdkInt} has the contrast enforcement to turn off. */
    static boolean hasNavigationBarContrast(int sdkInt) {
        return sdkInt >= 29;
    }

    /**
     * The `layoutInDisplayCutoutMode` the window gets: around a camera
     * cutout on a short edge too, or in landscape the window stops short
     * of the cutout's side, a black bar the app cannot paint. From API 30
     * on, where `safeArea()` counts the cutout (`NshView.publishEnvironment`),
     * so nothing of the app is drawn under it unasked. Android 15 does
     * this by itself for an app that targets it (it lays the window out as
     * `ALWAYS`, and has deprecated this mode), so there the window keeps
     * the system's.
     */
    static int layoutInDisplayCutoutMode(int sdkInt) {
        return sdkInt >= 30
                ? android.view.WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
                : android.view.WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_DEFAULT;
    }

    /**
     * Whether the system draws the window edge to edge by itself: from
     * Android 15 on, for an app that targets it, the window is laid out
     * behind transparent bars. `setDecorFitsSystemWindows`,
     * `setStatusBarColor` and `setNavigationBarColor` are deprecated there
     * (the colours do nothing), and Google Play reports an app that reaches
     * them, so the runtime does not ({@link LegacySystemBars#edgeToEdge}).
     */
    static boolean systemDrawsEdgeToEdge(int sdkInt, int targetSdk) {
        return sdkInt >= 35 && targetSdk >= 35;
    }

    /** Applies the setup to `activity`'s window. */
    static void apply(Activity activity) {
        android.view.Window window = activity.getWindow();
        // The decor view first: creating it reads the window's theme again
        // and resets what was set before from it, the navigation bar's
        // contrast among them (measured on API 34: set false here, read
        // true right after, the scrim still drawn).
        window.getDecorView();
        boolean bySystem = systemDrawsEdgeToEdge(Build.VERSION.SDK_INT, activity.getApplicationInfo().targetSdkVersion);
        if (!bySystem) LegacySystemBars.edgeToEdge(window);
        if (hasNavigationBarContrast(Build.VERSION.SDK_INT)) {
            window.setNavigationBarContrastEnforced(navigationBarContrastEnforced(Build.VERSION.SDK_INT));
        }
        if (!bySystem && Build.VERSION.SDK_INT >= 30) {
            android.view.WindowManager.LayoutParams attributes = window.getAttributes();
            attributes.layoutInDisplayCutoutMode = layoutInDisplayCutoutMode(Build.VERSION.SDK_INT);
            window.setAttributes(attributes);
        }
    }
}
