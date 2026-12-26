package com.longbridge.nsh;

import android.os.Build;
import android.view.View;
import android.view.Window;

/**
 * The system bar calls Android has deprecated, kept for the versions that
 * still need them and called only there: laying the window out behind
 * transparent bars where the system does not do it by itself
 * ({@link WindowSetup#systemDrawsEdgeToEdge}), and {@code setSystemUiVisibility}
 * below API 30, where {@code WindowInsetsController} does not exist. On a
 * newer Android the runtime does the same through the current APIs; Google
 * Play reports the deprecated ones an app reaches there.
 */
@SuppressWarnings("deprecation")
final class LegacySystemBars {

    private LegacySystemBars() {}

    /**
     * Lays {@code window} out behind its system bars and makes them
     * transparent, as the system does by itself where
     * {@link WindowSetup#systemDrawsEdgeToEdge} (the calls are deprecated there).
     */
    static void edgeToEdge(Window window) {
        if (Build.VERSION.SDK_INT >= 30) {
            window.setDecorFitsSystemWindows(false);
        } else {
            window.getDecorView().setSystemUiVisibility(View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                    | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                    | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION);
        }
        window.setStatusBarColor(0);
        window.setNavigationBarColor(0);
    }

    /** {@code SYSTEM_UI_FLAG_LIGHT_STATUS_BAR | SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR}: dark icons on both bars. */
    static final int LIGHT_BARS = View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR | View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;

    /** The light-bar flags of {@code decor}'s window that {@code mask} covers (below API 30). */
    static int lightBars(View decor, int mask) {
        return decor.getSystemUiVisibility() & mask;
    }

    /** Sets the light-bar flags {@code mask} covers on {@code decor}'s window to {@code flags} (below API 30). */
    static void setLightBars(View decor, int flags, int mask) {
        decor.setSystemUiVisibility(decor.getSystemUiVisibility() & ~mask | flags & mask);
    }

    /** The status bar of {@code decor}'s window: dark icons or light, hidden or shown (below API 30). */
    static void statusBar(View decor, boolean darkIcons, boolean hidden) {
        int flags = decor.getSystemUiVisibility();
        flags = darkIcons ? flags | View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR : flags & ~View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR;
        flags = hidden ? flags | View.SYSTEM_UI_FLAG_FULLSCREEN : flags & ~View.SYSTEM_UI_FLAG_FULLSCREEN;
        decor.setSystemUiVisibility(flags);
    }

    /** Whether {@code view}'s window hides the status bar (below API 30). */
    static boolean statusBarHidden(View view) {
        return (view.getWindowSystemUiVisibility() & View.SYSTEM_UI_FLAG_FULLSCREEN) != 0;
    }

    /** Hides the navigation bar over {@code decor}'s window as {@code under}'s does (below API 30). */
    static void matchNavigationBar(View under, View decor) {
        int mask = View.SYSTEM_UI_FLAG_HIDE_NAVIGATION | View.SYSTEM_UI_FLAG_IMMERSIVE
                | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY;
        int flags = under.getWindowSystemUiVisibility();
        if ((flags & View.SYSTEM_UI_FLAG_HIDE_NAVIGATION) == 0) return;
        decor.setSystemUiVisibility(decor.getSystemUiVisibility() | flags & mask);
    }

    /**
     * Hides both bars of {@code root}'s window, a swipe showing them for a moment (below API 30). Returns the flags
     * {@link #restoreBars} puts back.
     */
    static int hideBars(View root) {
        int flags = root.getSystemUiVisibility();
        root.setSystemUiVisibility(flags | View.SYSTEM_UI_FLAG_FULLSCREEN | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY);
        return flags;
    }

    /** Puts back the flags {@link #hideBars} returned (below API 30). */
    static void restoreBars(View root, int flags) {
        root.setSystemUiVisibility(flags);
    }
}
