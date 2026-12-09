package com.longbridge.nsh;

/**
 * Coverage for {@link WindowSetup}: the navigation bar's contrast
 * enforcement is off (the system scrim would band the app's own bottom
 * strip) and the window reaches around a short-edge cutout where the
 * safe area counts it. Plain JDK, constants inlined at compile time:
 *
 * <pre>
 * javac -d target/java-tests \
 *   -classpath "$ANDROID_HOME/platforms/android-35/android.jar" \
 *   crates/nsh-platform-android/java/com/longbridge/nsh/WindowSetup.java \
 *   crates/nsh-platform-android/tests/java/com/longbridge/nsh/WindowSetupTest.java
 * java -cp target/java-tests com.longbridge.nsh.WindowSetupTest
 * </pre>
 */
public final class WindowSetupTest {
    public static void main(String[] args) {
        // The scrim is always off: the app paints the strip itself, as it
        // does with gesture navigation.
        check("contrast off on API 29", !WindowSetup.navigationBarContrastEnforced(29));
        check("contrast off on API 34", !WindowSetup.navigationBarContrastEnforced(34));
        // The enforcement exists from API 29; below it there is nothing to set.
        check("no contrast before 29", !WindowSetup.hasNavigationBarContrast(28));
        check("contrast since 29", WindowSetup.hasNavigationBarContrast(29));

        int shortEdges = android.view.WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
        int defaultMode = android.view.WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_DEFAULT;
        check("cutout default before 30",
                WindowSetup.layoutInDisplayCutoutMode(29) == defaultMode);
        check("cutout short edges since 30",
                WindowSetup.layoutInDisplayCutoutMode(30) == shortEdges);
        check("cutout short edges on 34",
                WindowSetup.layoutInDisplayCutoutMode(34) == shortEdges);
        System.out.println("WindowSetupTest: ok");
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }
}
