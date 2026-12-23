package com.longbridge.nsh;

/**
 * Coverage for {@link WindowSetup}: the navigation bar's contrast
 * enforcement is off (the system scrim would band the app's own bottom
 * strip), the window reaches around a short-edge cutout where the safe
 * area counts it, and the deprecated edge-to-edge calls and modes are
 * used only where the system does not draw the window edge to edge
 * itself. Plain JDK, constants inlined at compile time:
 *
 * <pre>
 * javac -d target/java-tests \
 *   -classpath "$ANDROID_HOME/platforms/android-35/android.jar" \
 *   crates/nsh-platform-android/java/com/longbridge/nsh/WindowSetup.java \
 *   crates/nsh-platform-android/java/com/longbridge/nsh/LegacySystemBars.java \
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

        // The runtime lays the window out behind transparent bars and sets
        // the cutout mode itself (deprecated calls and modes) only where the
        // system does not: before Android 15, or for an app not targeting it.
        check("runtime edge to edge on API 34", !WindowSetup.systemDrawsEdgeToEdge(34, 35));
        check("runtime edge to edge on API 35 targeting 34", !WindowSetup.systemDrawsEdgeToEdge(35, 34));
        check("system edge to edge on API 35 targeting 35", WindowSetup.systemDrawsEdgeToEdge(35, 35));
        check("system edge to edge on API 36 targeting 36", WindowSetup.systemDrawsEdgeToEdge(36, 36));
        System.out.println("WindowSetupTest: ok");
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }
}
