package com.longbridge.nsh;

import java.lang.ref.WeakReference;
import java.util.ArrayList;
import java.util.List;

/**
 * Where a selection is on a text laid out over a {@code PrecomputedText}, and that asking leaves nothing behind.
 *
 * <ul>
 *   <li>The caret of a character inside a one-run line is inside the line, not at its far edge (Android 15 answers the
 *       edge from a layout over a {@code PrecomputedText}), and a point on the line hits the character under it.
 *   <li>The geometry layout keeps the drawn layout's lines instead of laying the paragraph out again (#4999), and
 *       answers every caret, hit and selection like a layout of the same spans laid out again: one run, runs of other
 *       sizes, bidirectional text, a tab, a first-line margin, paragraphs, letter spacing, centered text.
 *   <li>A {@code TIME} line: the median cost per key of a 1,000 character paragraph, measuring and laying it out, and
 *       then its caret through the geometry layout as before (laid out again) and now.
 *   <li>The layouts, and the {@code Prepared} they came from, are collected once nothing refers to them: laying out,
 *       hit testing and asking for ranges and carets (the geometry layout is built then) pin none of them.
 * </ul>
 *
 * <p>Runs on a device or emulator (the layouts are Android's), as an instrumentation: a bare {@code app_process} has
 * no system fonts, which the zygote loads for an app. The class is not part of the runtime, the Android build
 * compiles only {@code java/}. With the Android SDK ({@code BT} its build-tools, {@code JAR} an {@code android.jar}
 * of API 26 or later) and a debug key:
 *
 * <pre>
 * javac --release 11 -d out/classes -cp $JAR -sourcepath crates/nsh-platform-android/java \
 *   crates/nsh-platform-android/tests/java/com/longbridge/nsh/SelectionGeometryTest.java
 * $BT/d8 --min-api 26 --lib $JAR --output out/dex $(find out/classes -name '*.class')
 * cat &gt; out/AndroidManifest.xml &lt;&lt;'XML'
 * &lt;manifest xmlns:android="http://schemas.android.com/apk/res/android" package="com.longbridge.nsh.geometrytest"&gt;
 *   &lt;uses-sdk android:minSdkVersion="26" android:targetSdkVersion="35"/&gt;
 *   &lt;application android:label="geometrytest"/&gt;
 *   &lt;instrumentation android:name="com.longbridge.nsh.SelectionGeometryTest"
 *       android:targetPackage="com.longbridge.nsh.geometrytest"/&gt;
 * &lt;/manifest&gt;
 * XML
 * $BT/aapt2 link -o out/base.apk -I $JAR --manifest out/AndroidManifest.xml
 * (cd out/dex &amp;&amp; zip ../base.apk classes.dex)
 * $BT/zipalign -f 4 out/base.apk out/aligned.apk
 * $BT/apksigner sign --ks debug.jks --out out/test.apk out/aligned.apk
 * adb install -r -t out/test.apk
 * adb shell am instrument -w com.longbridge.nsh.geometrytest/com.longbridge.nsh.SelectionGeometryTest
 * </pre>
 *
 * <p>It prints a {@code PASS} or {@code FAIL} line for each check, and {@code ok} when all pass. The bug it covers is
 * Android 15's: run it on API 35 or later. On API 26 or 27 (no {@code PrecomputedText}) the same checks cover that
 * asking for carets, hits and ranges does not name the class: it threw {@code NoClassDefFoundError} there.
 */
public final class SelectionGeometryTest extends android.app.Instrumentation {
    private static final String TEXT =
            "The quick brown fox jumps over the lazy dog, and then it keeps running far away from here.";
    private static final float DENSITY = 2.5f;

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
        failed += run("a caret inside a one-run line is inside the line", SelectionGeometryTest::caretsInsideLine);
        failed += run("the geometry layout keeps the drawn lines and answers as laid out again",
                SelectionGeometryTest::sameAsLaidOutAgain);
        failed += run("timing per key", () -> {
            report.append(timing()).append('\n');
            return null;
        });
        failed += run("layouts and their text are collected", SelectionGeometryTest::collected);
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

    /** One run over all of {@link #TEXT}: the text of a `<Text>` without spans. */
    private static Object prepare() {
        int[] ints = {0, TEXT.length(), 400, 0, 0xff000000, 0, -1, -1, 0, 0, 0, -1};
        float[] floats = {16, 0, 0, 0, 0, 0, 0, 0, 0};
        return TextLayouts.prepare(TEXT, ints, floats, new String[0], TextLayouts.ALIGN_LEFT, 0, 0, DENSITY, 0, 0, 0, 0, 0,
                new float[0], null, 400, false, 16, 0);
    }

    /** {@code text} in runs: {start, end, size (sp), weight, letter spacing (sp)} each. */
    private static Object prepare(String text, int align, float indent, float[][] runs) {
        int[] ints = new int[runs.length * 12];
        float[] floats = new float[runs.length * 9];
        for (int i = 0; i < runs.length; i++) {
            int[] run = {(int) runs[i][0], (int) runs[i][1], (int) runs[i][3], 0, 0xff000000, 0, -1, -1, 0, 0, 0, -1};
            System.arraycopy(run, 0, ints, i * 12, 12);
            floats[i * 9] = runs[i][2];
            floats[i * 9 + 2] = runs[i][4];
        }
        return TextLayouts.prepare(text, ints, floats, new String[0], align, 0, 0, DENSITY, indent, 0, 0, 0, 0,
                new float[0], null, 400, false, runs[0][2], 0);
    }

    private static float[][] oneRun(String text) {
        return new float[][] {{0, text.length(), 16, 400, 0}};
    }

    private static String paragraph(int length) {
        StringBuilder b = new StringBuilder();
        while (b.length() < length) b.append(TEXT).append(' ');
        return b.substring(0, length);
    }

    private static String sameAsLaidOutAgain() {
        String mixed = "Hello \u05e9\u05dc\u05d5\u05dd \u05e2\u05d5\u05dc\u05dd 123 world, \u0645\u0631\u062d\u0628\u0627 "
                + "\u0628\u0627\u0644\u0639\u0627\u0644\u0645 and more text after it to wrap.";
        String runs = TEXT + " " + TEXT;
        String tabbed = "Name\tValue and a long description that wraps\tagain";
        String paragraphs = TEXT + "\n\n" + TEXT;
        Object[][] cases = {
            {"one run", prepare(TEXT, TextLayouts.ALIGN_LEFT, 0, oneRun(TEXT))},
            {"a long paragraph", prepare(paragraph(1000), TextLayouts.ALIGN_LEFT, 0, oneRun(paragraph(1000)))},
            {"runs of other sizes", prepare(runs, TextLayouts.ALIGN_LEFT, 0,
                    new float[][] {{0, 20, 16, 400, 0}, {20, 60, 22, 700, 0}, {60, runs.length(), 14, 400, 0}})},
            {"bidirectional", prepare(mixed, TextLayouts.ALIGN_AUTO, 0, oneRun(mixed))},
            {"right to left first", prepare("\u05e9\u05dc\u05d5\u05dd " + TEXT, TextLayouts.ALIGN_AUTO, 0,
                    oneRun("\u05e9\u05dc\u05d5\u05dd " + TEXT))},
            {"a tab", prepare(tabbed, TextLayouts.ALIGN_LEFT, 0, oneRun(tabbed))},
            {"a first-line margin", prepare(TEXT, TextLayouts.ALIGN_LEFT, 12, oneRun(TEXT))},
            {"paragraphs", prepare(paragraphs, TextLayouts.ALIGN_LEFT, 0, oneRun(paragraphs))},
            {"letter spacing", prepare(TEXT, TextLayouts.ALIGN_LEFT, 0, new float[][] {{0, TEXT.length(), 16, 400, 1.5f}})},
            {"centered", prepare(TEXT, TextLayouts.ALIGN_CENTER, 0, oneRun(TEXT))},
            {"right aligned", prepare(TEXT, TextLayouts.ALIGN_RIGHT, 0, oneRun(TEXT))},
        };
        for (Object[] c : cases) {
            String problem = compare((TextLayouts.Prepared) c[1]);
            if (problem != null) return c[0] + ": " + problem;
        }
        return null;
    }

    private static String compare(TextLayouts.Prepared prepared) {
        android.text.Layout drawn = (android.text.Layout) TextLayouts.layout(prepared, 160, 400);
        android.text.Layout g = TextLayouts.geometry(drawn);
        // Android 8 lays out without a PrecomputedText: the drawn layout answers itself.
        if (android.os.Build.VERSION.SDK_INT < 28) return g == drawn ? null : "the geometry layout is a " + g.getClass().getSimpleName();
        if (!(g instanceof TextLayouts.SameLines)) return "the geometry layout is a " + g.getClass().getSimpleName();
        if (TextLayouts.geometry(drawn) != g) return "the geometry layout is made again";
        android.text.Layout again = prepared.build(new android.text.SpannableString(drawn.getText()), drawn.getWidth());
        int lines = drawn.getLineCount();
        if (lines < 2) return "expected a wrapped text, got " + lines + " lines";
        if (again.getLineCount() != lines) return "laid out again it has " + again.getLineCount() + " lines, not " + lines;
        int length = drawn.getText().length();
        for (int offset = 0; offset <= length; offset++) {
            if (g.getLineForOffset(offset) != again.getLineForOffset(offset)) return "line of " + offset;
            if (differ(g.getPrimaryHorizontal(offset), again.getPrimaryHorizontal(offset))) {
                return "caret " + offset + " at " + g.getPrimaryHorizontal(offset) + ", laid out again "
                        + again.getPrimaryHorizontal(offset);
            }
            if (differ(g.getSecondaryHorizontal(offset), again.getSecondaryHorizontal(offset))) return "secondary caret " + offset;
            if (offset < length && g.isRtlCharAt(offset) != again.isRtlCharAt(offset)) return "direction of " + offset;
        }
        for (int line = 0; line < lines; line++) {
            if (g.getLineStart(line) != again.getLineStart(line)) return "line " + line + " starts elsewhere";
            if (g.getLineTop(line) != again.getLineTop(line) || g.getLineBottom(line) != again.getLineBottom(line)) {
                return "line " + line + " is at another height";
            }
            if (differ(g.getLineLeft(line), again.getLineLeft(line)) || differ(g.getLineRight(line), again.getLineRight(line))
                    || differ(g.getLineWidth(line), again.getLineWidth(line))) {
                return "line " + line + " spans " + g.getLineLeft(line) + ".." + g.getLineRight(line) + ", laid out again "
                        + again.getLineLeft(line) + ".." + again.getLineRight(line);
            }
            for (float x = -10; x < drawn.getWidth() + 10; x += 3.7f) {
                if (g.getOffsetForHorizontal(line, x) != again.getOffsetForHorizontal(line, x)) {
                    return "x " + x + " on line " + line + " hits " + g.getOffsetForHorizontal(line, x) + ", laid out again "
                            + again.getOffsetForHorizontal(line, x);
                }
            }
        }
        android.graphics.Path path = new android.graphics.Path();
        android.graphics.RectF a = new android.graphics.RectF(), b = new android.graphics.RectF();
        for (int start = 0; start < length; start += 7) {
            int end = Math.min(length, start + 11);
            g.getSelectionPath(start, end, path);
            path.computeBounds(a, true);
            again.getSelectionPath(start, end, path);
            path.computeBounds(b, true);
            if (differ(a.left, b.left) || differ(a.right, b.right) || differ(a.top, b.top) || differ(a.bottom, b.bottom)) {
                return "selection " + start + ".." + end + " is " + a + ", laid out again " + b;
            }
        }
        return null;
    }

    private static boolean differ(float a, float b) {
        return Math.abs(a - b) > 0.01f;
    }

    /**
     * Each key of a 1,000 character paragraph measures it again and lays it out; a caret then needs the geometry
     * layout. Medians in microseconds, over 40 keys after 10 to warm up.
     */
    private static String timing() {
        String base = paragraph(1000);
        int keys = 50, warm = 10;
        long[] measure = new long[keys - warm], before = new long[keys - warm], after = new long[keys - warm];
        for (int k = 0; k < keys; k++) {
            String text = base.substring(0, 500) + paragraph(k + 1) + base.substring(500);
            long t0 = System.nanoTime();
            TextLayouts.Prepared prepared = (TextLayouts.Prepared) prepare(text, TextLayouts.ALIGN_LEFT, 0, oneRun(text));
            android.text.Layout drawn = (android.text.Layout) TextLayouts.layout(prepared, 360, 4000);
            long t1 = System.nanoTime();
            android.text.Layout again = prepared.build(new android.text.SpannableString(drawn.getText()), drawn.getWidth());
            again.getPrimaryHorizontal(501 + k);
            long t2 = System.nanoTime();
            TextLayouts.caretRect(drawn, 501 + k, false, 1f);
            long t3 = System.nanoTime();
            if (k < warm) continue;
            measure[k - warm] = (t1 - t0) / 1000;
            before[k - warm] = (t2 - t1) / 1000;
            after[k - warm] = (t3 - t2) / 1000;
        }
        return "TIME per key (us, median of " + (keys - warm) + "): measure+layout " + median(measure)
                + ", caret laid out again " + median(before) + ", caret on the drawn lines " + median(after);
    }

    private static long median(long[] values) {
        long[] sorted = values.clone();
        java.util.Arrays.sort(sorted);
        return sorted[sorted.length / 2];
    }

    private static String caretsInsideLine() {
        Object layout = TextLayouts.layout(prepare(), 160, 400);
        float[] lines = TextLayouts.lines(layout, 1f);
        if (lines.length < 2 * TextLayouts.LINE_FLOATS) return "expected a wrapped text, got " + lines.length / TextLayouts.LINE_FLOATS + " lines";
        int end = (int) lines[1];
        float width = lines[2] + lines[4];
        float before = -1;
        for (int offset = 0; offset < end - 1; offset++) {
            float[] caret = TextLayouts.caretRect(layout, offset, false, 1f);
            float x = caret[0];
            if (x < before) return "caret " + offset + " at " + x + " is left of caret " + (offset - 1) + " at " + before;
            if (offset > 0 && x >= width - 1) return "caret " + offset + " at " + x + " is the line's end (" + width + ")";
            before = x;
            // The point on a character's middle hits it.
            float[] next = TextLayouts.caretRect(layout, offset + 1, false, 1f);
            long hit = TextLayouts.hitTest(layout, (x + next[0]) / 2 - 0.2f, 1, 1f);
            if (TextLayouts.hitOffset(hit) != offset && TextLayouts.hitOffset(hit) != offset + 1) {
                return "a point on character " + offset + " hit " + TextLayouts.hitOffset(hit);
            }
        }
        float[] word = TextLayouts.rangeRects(layout, 4, 9, 1f);
        if (word.length != 4) return "a word is " + word.length / 4 + " boxes";
        if (word[2] >= width / 2) return "the word \"quick\" is " + word[2] + " wide of a line " + width;
        return null;
    }

    /** Lays out, asks and lets go; returns only what must not outlive it. */
    private static List<WeakReference<Object>> use() {
        List<WeakReference<Object>> out = new ArrayList<>();
        // More widths than a Prepared keeps, one of them asked after others replaced it.
        for (int round = 0; round < 3; round++) {
            Object prepared = prepare();
            out.add(new WeakReference<>(prepared));
            List<Object> layouts = new ArrayList<>();
            for (int width = 100; width <= 300; width += 40) {
                Object layout = TextLayouts.layout(prepared, width, 400);
                layouts.add(layout);
                out.add(new WeakReference<>(layout));
                // The first round only lays out: a text nobody selects.
                if (round == 0) continue;
                TextLayouts.hitTest(layout, 10, 10, 1f);
                TextLayouts.caretRect(layout, 7, false, 1f);
                TextLayouts.rangeRects(layout, 4, 9, 1f);
            }
            if (round == 2) for (Object layout : layouts) TextLayouts.hitTest(layout, 20, 10, 1f);
        }
        return out;
    }

    private static String collected() {
        List<WeakReference<Object>> refs = use();
        int alive = 0;
        for (int attempt = 0; attempt < 30; attempt++) {
            // Allocation pressure, then a collection: a weakly reachable object goes.
            byte[][] ballast = new byte[64][];
            for (int i = 0; i < ballast.length; i++) ballast[i] = new byte[256 * 1024];
            Runtime.getRuntime().gc();
            alive = 0;
            for (WeakReference<Object> ref : refs) if (ref.get() != null) alive++;
            if (alive == 0) return null;
        }
        return alive + " of " + refs.size() + " layouts and texts are still reachable after collecting";
    }
}
