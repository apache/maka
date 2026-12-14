package com.longbridge.nsh;

/**
 * Between a view and its window's edges, which the safe area and the keyboard inset are measured from ({@link
 * NshView}). Plain arithmetic, so it can be tested without a device.
 *
 * <p>{@code View.getLocationInWindow} includes the window's pan: when a layout leaves the focused view under the
 * keyboard (a rotation with the keyboard up), the view root scrolls the whole window up to show it, and every
 * view's location in the window moves up with it, the root view's included. The insets do not move: the system bars
 * and the keyboard stay where they are on the screen. Measured from the location alone, the pan would count as the
 * view sitting under the status bar and above the keyboard: a taller top inset and a shorter keyboard, by the pan.
 * Measured from the root view's location, it cancels out.
 */
final class WindowGaps {
    private WindowGaps() {}

    /**
     * Between the view and its window's edges (px: left, top, right, bottom).
     *
     * @param at the view's location in the window ({@code getLocationInWindow})
     * @param rootAt the root view's location in the window, which is the window's pan (0, -scroll)
     */
    static int[] of(int[] at, int width, int height, int[] rootAt, int rootWidth, int rootHeight) {
        int left = at[0] - rootAt[0], top = at[1] - rootAt[1];
        return new int[] {left, top, rootWidth - left - width, rootHeight - top - height};
    }
}
