package com.longbridge.nsh;

/**
 * The theme a navigation screen reads its default colors from, as pure logic
 * testable on the plain JDK: {@link StackBox.ScreenBox} applies it,
 * {@code ScreenThemeTest} pins it.
 */
final class ScreenTheme {

    private ScreenTheme() {}

    /**
     * Whether {@code color} is dark (perceived luminance below the midpoint):
     * tells a host activity's DayNight theme apart from a single-appearance
     * theme when the app follows the system appearance.
     */
    static boolean isDarkColor(int color) {
        int r = (color >>> 16) & 0xff;
        int g = (color >>> 8) & 0xff;
        int b = color & 0xff;
        return 299 * r + 587 * g + 114 * b < 128_000;
    }

    /**
     * The platform theme resource to wrap the screen's context in for its
     * default colors, or {@code 0} to read the activity's own theme directly.
     *
     * <p>Standalone apps ({@code ownsSystemBars}) start in a single-appearance
     * manifest theme ({@code Theme.Material(.Light).NoActionBar}), so following
     * the system appearance still needs the system's default theme for
     * {@code night}. An embedded surface following the system keeps its host
     * activity's theme whenever that theme already matches {@code night}, and
     * falls back to the system's default theme otherwise.
     */
    static int overlay(int appearance, boolean ownsSystemBars, boolean night, int hostBackground) {
        if (appearance == 0 && !ownsSystemBars && isDarkColor(hostBackground) == night) {
            return 0;
        }
        return night
                ? android.R.style.Theme_DeviceDefault
                : android.R.style.Theme_DeviceDefault_Light;
    }
}
