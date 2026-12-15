package com.longbridge.nsh;

/**
 * Pure decisions for {@code headerBackgroundOnScroll} on Android navigation
 * screens, testable on the plain JDK: {@link StackBox.ScreenBox} applies them,
 * {@code HeaderScrollTest} pins them.
 */
final class HeaderScroll {

    private HeaderScroll() {}

    /** Whether content at vertical scroll offset {@code scrollY} (px) has scrolled under the header. */
    static boolean isScrolled(int scrollY) {
        return scrollY > 0;
    }

    /**
     * Target ARGB background color for the toolbar: transparent ({@code 0})
     * when {@code transparent} is set and either {@code backgroundOnScroll} is
     * off or content rests at the top; otherwise {@code opaqueColor}.
     */
    static int toolbarBackground(boolean transparent, boolean backgroundOnScroll,
            boolean scrolled, int opaqueColor) {
        if (transparent && (!backgroundOnScroll || !scrolled)) return 0;
        return opaqueColor;
    }

    /**
     * Visible area (px^2) of a scroll view candidate relative to the screen's
     * root bounds, or {@code 0} when it does not start at the top of the root
     * (within {@code 0.5 dp}) or is clipped out of view.
     */
    static float visibleAreaAtTop(float left, float top, float width, float height,
            float rootWidth, float rootHeight, float density) {
        if (top > 0.5f * density) return 0;
        float visibleWidth = Math.min(left + width, rootWidth) - Math.max(left, 0);
        float visibleHeight = Math.min(top + height, rootHeight) - Math.max(top, 0);
        if (visibleWidth <= 0 || visibleHeight <= 0) return 0;
        return visibleWidth * visibleHeight;
    }
}
