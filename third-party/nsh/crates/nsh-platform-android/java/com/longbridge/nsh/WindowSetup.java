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
     * this by itself for an app that targets it.
     */
    static int layoutInDisplayCutoutMode(int sdkInt) {
        return sdkInt >= 30
                ? android.view.WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
                : android.view.WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_DEFAULT;
    }

    /** Applies the setup to `activity`'s window. */
    @SuppressWarnings("deprecation")
    static void apply(Activity activity) {
        // The decor view first: creating it reads the window's theme again
        // and resets what was set before from it, the navigation bar's
        // contrast among them (measured on API 34: set false here, read
        // true right after, the scrim still drawn).
        activity.getWindow().getDecorView();
        if (Build.VERSION.SDK_INT >= 30) {
            activity.getWindow().setDecorFitsSystemWindows(false);
        } else {
            activity.getWindow().getDecorView().setSystemUiVisibility(
                    android.view.View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                            | android.view.View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                            | android.view.View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION);
        }
        activity.getWindow().setStatusBarColor(0);
        activity.getWindow().setNavigationBarColor(0);
        if (hasNavigationBarContrast(Build.VERSION.SDK_INT)) {
            activity.getWindow().setNavigationBarContrastEnforced(
                    navigationBarContrastEnforced(Build.VERSION.SDK_INT));
        }
        if (Build.VERSION.SDK_INT >= 30) {
            android.view.WindowManager.LayoutParams attributes = activity.getWindow().getAttributes();
            attributes.layoutInDisplayCutoutMode = layoutInDisplayCutoutMode(Build.VERSION.SDK_INT);
            activity.getWindow().setAttributes(attributes);
        }
    }
}
