package com.longbridge.nsh;

import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Color;

/**
 * Borders whose sides differ, drawn by {@link Decor#drawBorders}: each rounded corner's arc is drawn whole, in the
 * colors of the two sides beside it, split on the line from the outer corner through the inner one (as CSS); a side
 * without width leaves the whole arc to its neighbour.
 *
 * <p>Runs on a device or emulator (the drawing is Android's), as an instrumentation. The class is not part of the
 * runtime, the Android build compiles only {@code java/}. With the Android SDK ({@code BT} its build-tools, {@code JAR}
 * an {@code android.jar} of API 26 or later) and a debug key:
 *
 * <pre>
 * javac --release 11 -d out/classes -cp $JAR -sourcepath crates/nsh-platform-android/java \
 *   crates/nsh-platform-android/tests/java/com/longbridge/nsh/BorderCornersTest.java
 * $BT/d8 --min-api 26 --lib $JAR --output out/dex $(find out/classes -name '*.class')
 * cat &gt; out/AndroidManifest.xml &lt;&lt;'XML'
 * &lt;manifest xmlns:android="http://schemas.android.com/apk/res/android" package="com.longbridge.nsh.bordertest"&gt;
 *   &lt;uses-sdk android:minSdkVersion="26" android:targetSdkVersion="35"/&gt;
 *   &lt;application android:label="bordertest"/&gt;
 *   &lt;instrumentation android:name="com.longbridge.nsh.BorderCornersTest"
 *       android:targetPackage="com.longbridge.nsh.bordertest"/&gt;
 * &lt;/manifest&gt;
 * XML
 * $BT/aapt2 link -o out/base.apk -I $JAR --manifest out/AndroidManifest.xml
 * (cd out/dex &amp;&amp; zip ../base.apk classes.dex)
 * $BT/zipalign -f 4 out/base.apk out/aligned.apk
 * $BT/apksigner sign --ks debug.jks --out out/test.apk out/aligned.apk
 * adb install -r -t out/test.apk
 * adb shell am instrument -w com.longbridge.nsh.bordertest/com.longbridge.nsh.BorderCornersTest
 * </pre>
 *
 * <p>It prints a {@code PASS} or {@code FAIL} line for each check, and {@code ok} when all pass.
 */
public final class BorderCornersTest extends android.app.Instrumentation {
    private static final int RED = 0xffff0000, GREEN = 0xff00ff00, BLUE = 0xff0000ff, NONE = 0;

    private final StringBuilder report = new StringBuilder();

    @Override
    public void onCreate(android.os.Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override
    public void onStart() {
        super.onStart();
        report.append("API ").append(android.os.Build.VERSION.SDK_INT).append('\n');
        int failed = 0;
        failed += run("an open card's rounded top corners are drawn whole", BorderCornersTest::openCard);
        failed += run("a corner's arc splits between its sides' colors", BorderCornersTest::splitColors);
        failed += run("equal widths keep diagonal joins between different colors", BorderCornersTest::equalWidths);
        failed += run("a side without width leaves its corners' arcs to its neighbours", BorderCornersTest::noWidthSide);
        failed += run("thick and thin sides keep to their own parts", BorderCornersTest::thickAndThin);
        failed += run("only a standalone gradient is a single decoration", BorderCornersTest::singleGradient);
        report.append(failed == 0 ? "ok" : failed + " failed").append('\n');
        android.os.Bundle result = new android.os.Bundle();
        result.putString(android.app.Instrumentation.REPORT_KEY_STREAMRESULT, report.toString());
        finish(failed == 0 ? android.app.Activity.RESULT_OK : android.app.Activity.RESULT_CANCELED, result);
    }

    private interface Check {
        String run() throws Exception;
    }

    private int run(String what, Check check) {
        String problem;
        try {
            problem = check.run();
        } catch (Throwable t) {
            problem = t.toString();
        }
        report.append(problem == null ? "PASS " : "FAIL ").append(what).append(problem == null ? "" : ": " + problem).append('\n');
        return problem == null ? 0 : 1;
    }

    /** Draws borders (top, right, bottom, left) over a `w` x `h` box with corner `radii` from the top left. */
    private static Bitmap draw(int w, int h, float[] widths, int[] colors, float[] radii) {
        Decor d = new Decor();
        System.arraycopy(widths, 0, d.borderWidths, 0, 4);
        System.arraycopy(colors, 0, d.borderColors, 0, 4);
        System.arraycopy(radii, 0, d.radii, 0, 4);
        d.setBounds(0, 0, w, h);
        Bitmap bitmap = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888);
        d.drawBorders(new Canvas(bitmap));
        return bitmap;
    }

    /** Null when pixel (x, y) is `color` (or clear for `NONE`), else what it is. */
    private static String expect(Bitmap bitmap, int x, int y, int color) {
        int p = bitmap.getPixel(x, y);
        boolean ok;
        if (color == NONE) {
            ok = Color.alpha(p) < 24;
        } else {
            ok = Color.alpha(p) > 216 && near(Color.red(p), Color.red(color)) && near(Color.green(p), Color.green(color))
                    && near(Color.blue(p), Color.blue(color));
        }
        return ok ? null : String.format("(%d, %d) is #%08x, expected #%08x", x, y, p, color);
    }

    private static boolean near(int a, int b) {
        return Math.abs(a - b) < 48;
    }

    private static String all(String... problems) {
        StringBuilder s = new StringBuilder();
        for (String p : problems) {
            if (p != null) s.append(s.length() == 0 ? "" : "; ").append(p);
        }
        return s.length() == 0 ? null : s.toString();
    }

    /** Top, left and right borders of one color, rounded top corners (a card open at the bottom). */
    private static String openCard() {
        Bitmap b = draw(200, 120, new float[] {3, 3, 0, 3}, new int[] {RED, RED, RED, RED}, new float[] {48, 48, 0, 0});
        // The arcs' middles: radius 46.5 around (48, 48) and (152, 48), at 45 degrees.
        return all(expect(b, 15, 15, RED), expect(b, 184, 15, RED), expect(b, 100, 1, RED), expect(b, 1, 100, RED),
                expect(b, 198, 100, RED), expect(b, 100, 118, NONE), expect(b, 100, 60, NONE), expect(b, 40, 40, NONE));
    }

    /** A red top between blue sides: the arc is red above the corner's diagonal, blue below it. */
    private static String splitColors() {
        Bitmap b = draw(200, 120, new float[] {3, 3, 0, 3}, new int[] {RED, BLUE, NONE, BLUE}, new float[] {48, 48, 0, 0});
        // Radius 46.5 around (48, 48) at 60 and 30 degrees from the left, and the mirror on the right.
        return all(expect(b, 24, 7, RED), expect(b, 7, 24, BLUE), expect(b, 175, 7, RED), expect(b, 192, 24, BLUE),
                expect(b, 100, 1, RED), expect(b, 1, 100, BLUE), expect(b, 100, 60, NONE));
    }

    private static String equalWidths() {
        Bitmap b = draw(200, 120, new float[] {3, 3, 3, 3}, new int[] {RED, BLUE, GREEN, BLUE},
                new float[] {48, 48, 48, 48});
        return all(expect(b, 24, 7, RED), expect(b, 7, 24, BLUE), expect(b, 175, 112, GREEN),
                expect(b, 192, 95, BLUE), expect(b, 100, 60, NONE));
    }

    /** No left border: the top and bottom arcs on the left are the top's and the bottom's, down to the edge. */
    private static String noWidthSide() {
        Bitmap b = draw(200, 120, new float[] {3, 3, 3, 0}, new int[] {RED, BLUE, GREEN, NONE},
                new float[] {24, 24, 24, 24});
        // Between the outer circle (radius 24) and the inner ellipse (24 by 21) around (24, 24) and (24, 96).
        return all(expect(b, 8, 6, RED), expect(b, 8, 113, GREEN), expect(b, 198, 60, BLUE), expect(b, 1, 60, NONE),
                expect(b, 100, 60, NONE));
    }

    /** Thick top and bottom, thin sides: the bottom half of the box is the bottom's, though its sides are thin. */
    private static String thickAndThin() {
        Bitmap b = draw(200, 40, new float[] {10, 1, 10, 1}, new int[] {RED, BLUE, GREEN, BLUE},
                new float[] {16, 16, 16, 16});
        return all(expect(b, 100, 4, RED), expect(b, 100, 35, GREEN), expect(b, 0, 20, BLUE), expect(b, 199, 20, BLUE),
                expect(b, 100, 20, NONE));
    }

    private static String singleGradient() {
        Decor decor = new Decor();
        Decor.Gradient gradient = new Decor.Gradient();
        decor.gradients = new Decor.Gradient[] {gradient};
        if (!decor.hasSingleDecoration()) return "a standalone gradient needs a layer";
        decor.fill = RED;
        if (decor.hasSingleDecoration()) return "a gradient over a fill skips the layer";
        decor.fill = NONE;
        java.util.Arrays.fill(decor.borderWidths, 3);
        java.util.Arrays.fill(decor.borderColors, BLUE);
        if (decor.hasSingleDecoration()) return "a gradient under a border skips the layer";
        java.util.Arrays.fill(decor.borderWidths, 0);
        decor.gradients = new Decor.Gradient[] {gradient, gradient};
        return decor.hasSingleDecoration() ? "two gradients skip the layer" : null;
    }
}
