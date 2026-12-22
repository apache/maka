package com.longbridge.nsh;

/**
 * Coverage for {@link SafeInsets}: display cutout safe insets stay included
 * across SDK levels and when system bars are hidden. Plain JDK, no Android
 * runtime classes loaded:
 *
 * <pre>
 * javac -d target/java-tests \
 *   -classpath "$ANDROID_HOME/platforms/android-35/android.jar" \
 *   crates/nsh-platform-android/java/com/longbridge/nsh/SafeInsets.java \
 *   crates/nsh-platform-android/tests/java/com/longbridge/nsh/SafeInsetsTest.java
 * java -cp target/java-tests com.longbridge.nsh.SafeInsetsTest
 * </pre>
 */
public final class SafeInsetsTest {
    public static void main(String[] args) {
        // SDK level boundaries.
        check("no cutout before API 28", !SafeInsets.hasDisplayCutout(27));
        check("cutout since API 28", SafeInsets.hasDisplayCutout(28));
        check("cutout on API 29", SafeInsets.hasDisplayCutout(29));
        check("cutout on API 30", SafeInsets.hasDisplayCutout(30));

        check("no typed insets before API 30", !SafeInsets.hasTypedInsets(29));
        check("typed insets since API 30", SafeInsets.hasTypedInsets(30));
        check("typed insets on API 35", SafeInsets.hasTypedInsets(35));

        // API 30+: landscape with hidden status bar and left camera cutout
        // where getInsets(systemBars() | displayCutout()) drops the cutout.
        same("API 30+ landscape hidden status bar, left cutout",
                SafeInsets.merge(0, 0, 48, 0, 0, 0, 0, 110, 0, 0, 0, 110),
                0, 0, 48, 110);

        // API 30+: landscape rotated 180 degrees with right camera cutout.
        same("API 30+ landscape hidden status bar, right cutout",
                SafeInsets.merge(0, 0, 48, 0, 0, 110, 0, 0, 0, 110, 0, 0),
                0, 110, 48, 0);

        // API 30+: portrait with hidden status bar and top notch.
        same("API 30+ portrait hidden status bar, top notch",
                SafeInsets.merge(0, 0, 48, 0, 96, 0, 0, 0, 96, 0, 0, 0),
                96, 0, 48, 0);

        // API 30+: hidden status bar on a device without a cutout.
        same("API 30+ hidden status bar without cutout",
                SafeInsets.merge(0, 0, 48, 0, 0, 0, 0, 0, 0, 0, 0, 0),
                0, 0, 48, 0);

        // API 30+: cutout reported only by DisplayCutout.
        same("API 30+ cutout only from DisplayCutout",
                SafeInsets.merge(0, 0, 0, 0, 0, 0, 0, 0, 88, 0, 0, 0),
                88, 0, 0, 0);

        // API 30+: cutout reported only by getInsetsIgnoringVisibility.
        same("API 30+ cutout only from getInsetsIgnoringVisibility",
                SafeInsets.merge(0, 0, 0, 0, 0, 0, 0, 92, 0, 0, 0, 0),
                0, 0, 0, 92);

        // API 30+: distinct values per edge with mixed winners across all 3 sources.
        same("API 30+ edge-wise max preserves top, right, bottom, left order",
                SafeInsets.merge(120, 10, 72, 20, 80, 40, 15, 95, 90, 35, 30, 110),
                120, 40, 72, 110);

        // API 28-29: hidden status bar with top notch.
        same("API 28-29 hidden status bar with top notch",
                SafeInsets.legacy(0, 0, 48, 0, 84, 0, 0, 0, Integer.MAX_VALUE),
                84, 0, 48, 0);

        // API 28-29: landscape left cutout with right 3-button navigation bar.
        same("API 28-29 landscape left cutout and right nav bar",
                SafeInsets.legacy(0, 126, 0, 0, 0, 0, 0, 96, Integer.MAX_VALUE),
                0, 126, 0, 96);

        // API 28-29: device without cutout (null DisplayCutout -> zeros).
        same("API 28-29 without cutout",
                SafeInsets.legacy(72, 0, 48, 0, 0, 0, 0, 0, Integer.MAX_VALUE),
                72, 0, 48, 0);

        // API 28-29: distinct values per edge with mixed winners.
        same("API 28-29 edge-wise max preserves top, right, bottom, left order",
                SafeInsets.legacy(10, 200, 30, 400, 100, 20, 300, 40, Integer.MAX_VALUE),
                100, 200, 300, 400);

        // An Android dialog reports the keyboard separately. Limit only
        // the system inset, even if the cutout is taller than the bar.
        same("legacy dialog with keyboard and right cutout",
                SafeInsets.legacy(0, 0, 840, 0, 0, 92, 0, 0, 48),
                0, 92, 48, 0);
        same("legacy dialog with keyboard and bottom cutout",
                SafeInsets.legacy(0, 0, 840, 0, 0, 0, 86, 0, 48),
                0, 0, 86, 0);
        same("legacy dialog with hidden bars and a left cutout",
                SafeInsets.legacy(0, 0, 0, 0, 0, 0, 0, 110, 48),
                0, 0, 0, 110);

        int[] notch = SafeInsets.merge(48, 0, 0, 0, 96, 0, 0, 0, 0, 0, 0, 0);
        check("dialog below the status bar keeps the rest of a taller notch",
                SafeInsets.modalTop(notch[0], 48) == 48);
        check("sheet at the window edge keeps the whole notch",
                SafeInsets.modalTop(notch[0], 0) == 96);
        check("dialog below the status bar leaves no second gap",
                SafeInsets.modalTop(48, 48) == 0);

        // Navigation screen top safe-area inset below its header.
        check("opaque header reports 0 top inset",
                SafeInsets.screenTop(true, false, 96f, 40f) == 0f);
        check("hidden header reports surface safeTop",
                SafeInsets.screenTop(false, false, 0f, 40f) == 40f);
        check("hidden transparent header reports surface safeTop",
                SafeInsets.screenTop(false, true, 0f, 40f) == 40f);
        check("transparent header reports headerHeight (status bar + bar)",
                SafeInsets.screenTop(true, true, 96f, 40f) == 96f);
        check("transparent header below status bar reports bar height",
                SafeInsets.screenTop(true, true, 56f, 40f) == 56f);
        check("transparent header before layout falls back to safeTop",
                SafeInsets.screenTop(true, true, 0f, 40f) == 40f);

        System.out.println("SafeInsetsTest: ok");
    }

    private static void same(String what, int[] got, int top, int right, int bottom, int left) {
        check(what + " (got " + java.util.Arrays.toString(got) + ")",
                got[0] == top && got[1] == right && got[2] == bottom && got[3] == left);
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }
}
