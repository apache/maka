package com.longbridge.nsh;

import android.os.Build;
import android.view.DisplayCutout;
import android.view.View;
import android.view.WindowInsets;

/**
 * Safe-area insets from the system bars and the display cutout (px: top,
 * right, bottom, left) and the software keyboard's height, for the surface
 * and each dialog window. The JDK tests pin the SDK and merge decisions.
 *
 * <p>On some OEM devices, hiding the status bar causes
 * {@code WindowInsets.getInsets(Type.systemBars() | Type.displayCutout())} to
 * return zero on the cutout's edge even though
 * {@code getInsetsIgnoringVisibility(Type.displayCutout())} and
 * {@code getDisplayCutout()} still report its safe inset. On API 28–29,
 * {@code getSystemWindowInset*()} omits {@code DisplayCutout} altogether.
 * Merging the sources edge-wise with {@code Math.max} keeps content clear of
 * the cutout when the system bars are hidden.
 *
 * <p>Before API 30 the navigation bar and the keyboard share one inset, the
 * bottom one of {@code getSystemWindowInset*()}. The window's stable inset is
 * the height of the bar alone, so it tells the two apart ({@link
 * #navigationBar}, {@link #keyboard(int, int, int)}), as in AndroidX's
 * {@code WindowInsetsCompat}. It is read from the root insets: the decor view
 * consumes the stable insets before the views get theirs, and with the 0 they
 * see the navigation bar would pass for a keyboard.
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
     * The navigation bar's part of the bottom system inset before API 30: at
     * most the bar's height ({@code stableBottom}), and none while the bar is
     * hidden, though the stable inset keeps its height then.
     */
    static int navigationBar(int systemBottom, int stableBottom) {
        return Math.min(systemBottom, stableBottom);
    }

    /**
     * The keyboard's height by the bottom system inset before API 30, 0 while
     * it is hidden. It counts from the window's bottom edge, the navigation
     * bar behind the keyboard included, as {@code getInsets(Type.ime())} does
     * later. A cutout at the bottom fills that inset too where the window has
     * no navigation bar there ({@code stableBottom} 0).
     */
    static int keyboard(int systemBottom, int stableBottom, int cutoutBottom) {
        return systemBottom > Math.max(stableBottom, cutoutBottom) ? systemBottom : 0;
    }

    /**
     * Before API 30: the keyboard is taken out of the bottom system inset
     * before merging the cutout, which can extend farther into the window than
     * the navigation bar.
     */
    static int[] legacy(int barsTop, int barsRight, int barsBottom, int barsLeft,
            int cutoutTop, int cutoutRight, int cutoutBottom, int cutoutLeft, int stableBottom) {
        return new int[] {
            Math.max(barsTop, cutoutTop),
            Math.max(barsRight, cutoutRight),
            Math.max(navigationBar(barsBottom, stableBottom), cutoutBottom),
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

    /** The insets of {@code in}'s window as the system gave them, before any view consumed a part. */
    private static WindowInsets root(View in, WindowInsets insets) {
        WindowInsets root = in.getRootWindowInsets();
        return root != null ? root : insets;
    }

    /**
     * How far the software keyboard reaches up the window of {@code in} (px,
     * from the window's bottom edge) by {@code insets}, 0 while it is hidden
     * or {@code insets} is null.
     */
    @SuppressWarnings("deprecation")
    static int keyboard(View in, WindowInsets insets) {
        if (insets == null) return 0;
        if (hasTypedInsets(Build.VERSION.SDK_INT)) return insets.getInsets(WindowInsets.Type.ime()).bottom;
        WindowInsets root = root(in, insets);
        DisplayCutout cutout = hasDisplayCutout(Build.VERSION.SDK_INT) ? root.getDisplayCutout() : null;
        return keyboard(insets.getSystemWindowInsetBottom(), root.getStableInsetBottom(),
                cutout != null ? cutout.getSafeInsetBottom() : 0);
    }

    /**
     * Resolves the safe-area insets of {@code in}'s window from {@code insets}
     * (px: top, right, bottom, left), without the software keyboard. Returns
     * zeros when {@code insets} is null.
     */
    @SuppressWarnings("deprecation")
    static int[] from(View in, WindowInsets insets) {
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
                cutout != null ? cutout.getSafeInsetLeft() : 0, root(in, insets).getStableInsetBottom());
    }
}
