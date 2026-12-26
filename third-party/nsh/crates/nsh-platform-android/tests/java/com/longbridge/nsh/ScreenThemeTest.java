package com.longbridge.nsh;

/**
 * Coverage for {@link ScreenTheme}: a standalone app following the system
 * appearance still resolves dark or light defaults when its manifest uses a
 * single-appearance Material theme, while an embedded surface keeps a host
 * activity's theme whenever that theme already matches the system appearance.
 * Plain JDK, constants inlined at compile time:
 *
 * <pre>
 * javac -d target/java-tests \
 *   -classpath "$ANDROID_HOME/platforms/android-35/android.jar" \
 *   crates/nsh-platform-android/java/com/longbridge/nsh/ScreenTheme.java \
 *   crates/nsh-platform-android/tests/java/com/longbridge/nsh/ScreenThemeTest.java
 * java -cp target/java-tests com.longbridge.nsh.ScreenThemeTest
 * </pre>
 */
public final class ScreenThemeTest {
    private static final int DARK = android.R.style.Theme_DeviceDefault;
    private static final int LIGHT = android.R.style.Theme_DeviceDefault_Light;

    public static void main(String[] args) {
        check("white is light", !ScreenTheme.isDarkColor(0xffffffff));
        check("material light background is light", !ScreenTheme.isDarkColor(0xfffafafa));
        check("material dark background is dark", ScreenTheme.isDarkColor(0xff121212));
        check("material 3 dark surface is dark", ScreenTheme.isDarkColor(0xff141218));
        check("material 3 light surface is light", !ScreenTheme.isDarkColor(0xfffef7ff));

        // Standalone apps (`ownsSystemBars = true`) follow `night` even when
        // `appearance == 0` ("system"), because DevActivity / AppActivity use
        // a single-appearance Material theme in the manifest.
        check("standalone system dark overlays dark theme",
                ScreenTheme.overlay(0, true, true, 0xfffafafa) == DARK);
        check("standalone system light overlays light theme",
                ScreenTheme.overlay(0, true, false, 0xfffafafa) == LIGHT);
        check("standalone explicit dark overlays dark theme",
                ScreenTheme.overlay(2, true, true, 0xfffafafa) == DARK);
        check("standalone explicit light overlays light theme",
                ScreenTheme.overlay(1, true, false, 0xff121212) == LIGHT);

        // Embedded surfaces (`ownsSystemBars = false`) keep a matching host
        // DayNight theme when following the system, and fall back when the
        // host theme does not match `night` or the app overrides appearance.
        check("embedded system dark keeps dark host theme",
                ScreenTheme.overlay(0, false, true, 0xff10141c) == 0);
        check("embedded system light keeps light host theme",
                ScreenTheme.overlay(0, false, false, 0xfffef9f0) == 0);
        check("embedded system dark overrides light-only host theme",
                ScreenTheme.overlay(0, false, true, 0xfffafafa) == DARK);
        check("embedded system light overrides dark-only host theme",
                ScreenTheme.overlay(0, false, false, 0xff121212) == LIGHT);
        check("embedded explicit dark overrides dark host theme",
                ScreenTheme.overlay(2, false, true, 0xff10141c) == DARK);
        check("embedded explicit light overrides light host theme",
                ScreenTheme.overlay(1, false, false, 0xfffef9f0) == LIGHT);

        // The window background follows the content's darkness, so Android 15+
        // does not force dark navigation buttons over a dark app (#7066).
        check("dark app replaces a light theme background",
                ScreenTheme.windowBackground(0xfffafafa, true) == 0xff000000);
        check("light app replaces a dark background",
                ScreenTheme.windowBackground(0xff000000, false) == 0xffffffff);
        check("dark app keeps a dark launch background",
                ScreenTheme.windowBackground(0xff14100d, true) == 0xff14100d);
        check("light app keeps a light launch background",
                ScreenTheme.windowBackground(0xfffef7ff, false) == 0xfffef7ff);
        check("a transparent background stays",
                ScreenTheme.windowBackground(0x00000000, false) == 0x00000000);

        System.out.println("ScreenThemeTest: ok");
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }
}
