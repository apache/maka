package com.longbridge.nsh;

import android.os.Build;
import android.view.DisplayCutout;
import android.view.WindowInsets;

/**
 * Safe-area insets from the system bars and the display cutout (px: top,
 * right, bottom, left) for the surface and each dialog window. The JDK
 * tests pin the SDK and merge decisions.
 *
 * <p>On some OEM devices, hiding the status bar causes
 * {@code WindowInsets.getInsets(Type.systemBars() | Type.displayCutout())} to
 * return zero on the cutout's edge even though
 * {@code getInsetsIgnoringVisibility(Type.displayCutout())} and
 * {@code getDisplayCutout()} still report its safe inset. On API 28–29,
 * {@code getSystemWindowInset*()} omits {@code DisplayCutout} altogether.
 * Merging the sources edge-wise with {@code Math.max} keeps content clear of
 * the cutout when the system bars are hidden.
 */
final class SafeInsets {
    private SafeInsets() {}

    /** Whether {@code sdkInt} provides typed {@code WindowInsets.Type} and {@code getInsetsIgnoringVisibility}. */
    static boolean hasTypedInsets(int sdkInt) {
        return sdkInt >= 30;
    }

    /** Whether {@code sdkInt} provides {@code WindowInsets.getDisplayCutout()}. */
    static boolean hasDisplayCutout(int sdkInt) {
        return sdkInt >= 28;
    }

    /**
     * Before API 30 the keyboard shares the bottom system inset with the
     * navigation bar. A dialog limits that inset to the bar's height before
     * merging the cutout, which can extend farther into the window.
     */
    static int[] legacy(int barsTop, int barsRight, int barsBottom, int barsLeft,
            int cutoutTop, int cutoutRight, int cutoutBottom, int cutoutLeft, int bottomLimit) {
        return new int[] {
            Math.max(barsTop, cutoutTop),
            Math.max(barsRight, cutoutRight),
            Math.max(Math.min(barsBottom, bottomLimit), cutoutBottom),
            Math.max(barsLeft, cutoutLeft),
        };
    }

    /**
     * Merges visible system/cutout insets, visibility-ignoring cutout insets,
     * and {@code DisplayCutout} safe insets (px: top, right, bottom, left),
     * taking the per-edge maximum.
     */
    static int[] merge(int barsTop, int barsRight, int barsBottom, int barsLeft,
            int ignoringTop, int ignoringRight, int ignoringBottom, int ignoringLeft,
            int cutoutTop, int cutoutRight, int cutoutBottom, int cutoutLeft) {
        return new int[] {
            Math.max(barsTop, Math.max(ignoringTop, cutoutTop)),
            Math.max(barsRight, Math.max(ignoringRight, cutoutRight)),
            Math.max(barsBottom, Math.max(ignoringBottom, cutoutBottom)),
            Math.max(barsLeft, Math.max(ignoringLeft, cutoutLeft)),
        };
    }

    /** Only the part of a notch or bar below the top of the dialog's content (px). */
    static int modalTop(int safeTop, int contentTop) {
        return Math.max(0, safeTop - contentTop);
    }

    /**
     * Top safe-area inset (dp) reported to a navigation screen's content:
     * {@code 0} below an opaque header (the core already placed the content
     * under it), the header's height under a transparent header (status bar
     * plus bar, so {@code env(safe-area-inset-top)} keeps foreground content
     * clear of the bar while backgrounds reach behind it), or the surface's
     * top safe area when no header is shown.
     */
    static float screenTop(boolean headerVisible, boolean headerTransparent,
            float headerHeight, float safeTop) {
        if (!headerVisible) return safeTop;
        if (!headerTransparent) return 0;
        return headerHeight > 0 ? headerHeight : safeTop;
    }

    /**
     * Resolves safe-area insets from {@code insets} (px: top, right, bottom, left).
     * Returns zeros when {@code insets} is null.
     */
    static int[] from(WindowInsets insets) {
        return from(insets, Integer.MAX_VALUE);
    }

    /** As {@link #from(WindowInsets)}, limiting only the legacy bottom system inset. */
    @SuppressWarnings("deprecation")
    static int[] from(WindowInsets insets, int legacyBottomLimit) {
        if (insets == null) return new int[4];
        if (hasTypedInsets(Build.VERSION.SDK_INT)) {
            android.graphics.Insets bars =
                    insets.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
            android.graphics.Insets cutoutInsets =
                    insets.getInsetsIgnoringVisibility(WindowInsets.Type.displayCutout());
            DisplayCutout cutout = insets.getDisplayCutout();
            int cutoutTop = cutout != null ? cutout.getSafeInsetTop() : 0;
            int cutoutRight = cutout != null ? cutout.getSafeInsetRight() : 0;
            int cutoutBottom = cutout != null ? cutout.getSafeInsetBottom() : 0;
            int cutoutLeft = cutout != null ? cutout.getSafeInsetLeft() : 0;
            return merge(bars.top, bars.right, bars.bottom, bars.left,
                    cutoutInsets.top, cutoutInsets.right, cutoutInsets.bottom, cutoutInsets.left,
                    cutoutTop, cutoutRight, cutoutBottom, cutoutLeft);
        }
        int top = insets.getSystemWindowInsetTop();
        int right = insets.getSystemWindowInsetRight();
        int bottom = insets.getSystemWindowInsetBottom();
        int left = insets.getSystemWindowInsetLeft();
        DisplayCutout cutout = hasDisplayCutout(Build.VERSION.SDK_INT) ? insets.getDisplayCutout() : null;
        return legacy(top, right, bottom, left,
                cutout != null ? cutout.getSafeInsetTop() : 0,
                cutout != null ? cutout.getSafeInsetRight() : 0,
                cutout != null ? cutout.getSafeInsetBottom() : 0,
                cutout != null ? cutout.getSafeInsetLeft() : 0, legacyBottomLimit);
    }
}
