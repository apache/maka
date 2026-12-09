package com.longbridge.nsh;

import android.os.Build;
import android.view.DisplayCutout;
import android.view.WindowInsets;

/**
 * Safe-area insets from the system bars and the display cutout (px: top,
 * right, bottom, left), as data testable on the plain JDK: {@link NshView}
 * reads them through {@link #from}, and the JDK tests pin the SDK and merge
 * decisions.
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
     * Merges system-window insets with {@code DisplayCutout} safe insets
     * (px: top, right, bottom, left), taking the per-edge maximum.
     */
    static int[] merge(int barsTop, int barsRight, int barsBottom, int barsLeft,
            int cutoutTop, int cutoutRight, int cutoutBottom, int cutoutLeft) {
        return new int[] {
            Math.max(barsTop, cutoutTop),
            Math.max(barsRight, cutoutRight),
            Math.max(barsBottom, cutoutBottom),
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

    /**
     * Resolves safe-area insets from {@code insets} (px: top, right, bottom, left).
     * Returns zeros when {@code insets} is null.
     */
    @SuppressWarnings("deprecation")
    static int[] from(WindowInsets insets) {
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
        if (hasDisplayCutout(Build.VERSION.SDK_INT)) {
            DisplayCutout cutout = insets.getDisplayCutout();
            if (cutout != null) {
                return merge(top, right, bottom, left,
                        cutout.getSafeInsetTop(), cutout.getSafeInsetRight(),
                        cutout.getSafeInsetBottom(), cutout.getSafeInsetLeft());
            }
        }
        return new int[] {top, right, bottom, left};
    }
}
