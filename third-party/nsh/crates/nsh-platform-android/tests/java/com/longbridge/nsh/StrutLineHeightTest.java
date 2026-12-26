package com.longbridge.nsh;

import java.util.Arrays;

/**
 * A smaller nested run does not lower its line below the paragraph's strut ("13" with a smaller " cards"); a
 * larger run and a text of one size keep their line heights.
 *
 * <p>An instrumentation on a device or emulator, built and run as {@link SelectionGeometryTest} (package
 * {@code com.longbridge.nsh.struttest}). It prints {@code PASS} or {@code FAIL} per check and {@code ok} when all pass.
 */
public final class StrutLineHeightTest extends android.app.Instrumentation {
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
        failed += run("a smaller nested run keeps the strut's line", StrutLineHeightTest::smallerRun);
        failed += run("a smaller inline run lays out as the paragraph's own text", StrutLineHeightTest::inlineCode);
        failed += run("a text of one size is unchanged", StrutLineHeightTest::oneSize);
        failed += run("a larger run keeps its own line height", StrutLineHeightTest::largerRun);
        failed += run("feature strings apply to individual runs and reset", StrutLineHeightTest::features);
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

    /**
     * {@code text} with runs of {@code {start, end, size, lineHeight}} (dp), under a strut of {@code strutSize} and
     * {@code strutLineHeight} (0: none).
     */
    private static Object prepare(String text, float[][] runs, float strutSize, float strutLineHeight) {
        int[] ints = new int[runs.length * 12];
        float[] floats = new float[runs.length * 9];
        for (int i = 0; i < runs.length; i++) {
            int[] span = {(int) runs[i][0], (int) runs[i][1], 400, 0, 0xff000000, 0, -1, -1, 0, 0, 0, -1};
            System.arraycopy(span, 0, ints, i * 12, 12);
            floats[i * 9] = runs[i][2];
            floats[i * 9 + 1] = runs[i][3];
        }
        return TextLayouts.prepare(text, ints, floats, new String[0], TextLayouts.ALIGN_LEFT, 0, 0, DENSITY, 0, 0, 0,
                0, 0, new float[0], null, 400, false, strutSize, strutLineHeight);
    }

    private static String features() {
        String settings = "'liga' 0, 'ss01' 3";
        int[] ints = {0, 3, 400, 0, 0xff000000, 0, -1, 0, 0, 0, 0, -1,
                      3, 6, 400, 0, 0xff000000, 0, -1, -1, 0, 0, 0, -1};
        float[] floats = {24, 0, 0, 0, 0, 0, 0, 0, 0, 24, 0, 0, 0, 0, 0, 0, 0, 0};
        TextLayouts.Prepared prepared = (TextLayouts.Prepared) TextLayouts.prepare("ffiffi", ints, floats,
                new String[]{settings}, TextLayouts.ALIGN_LEFT, 0, 0, DENSITY, 0, 0, 0, 0, 0,
                new float[0], null, 400, false, 24, 0);
        android.text.Spanned text = (android.text.Spanned) prepared.text;
        android.text.TextPaint paint = new android.text.TextPaint(prepared.paint);
        for (int start : new int[]{0, 3}) {
            for (android.text.style.MetricAffectingSpan span : text.getSpans(start, start + 3,
                    android.text.style.MetricAffectingSpan.class)) span.updateMeasureState(paint);
            if (!java.util.Objects.equals(start == 0 ? settings : null, paint.getFontFeatureSettings()))
                return "wrong measurement features at " + start;
            for (android.text.style.MetricAffectingSpan span : text.getSpans(start, start + 3,
                    android.text.style.MetricAffectingSpan.class)) span.updateDrawState(paint);
            if (!java.util.Objects.equals(start == 0 ? settings : null, paint.getFontFeatureSettings()))
                return "wrong drawing features at " + start;
        }
        return null;
    }

    private static float height(Object prepared) {
        return Float.intBitsToFloat((int) TextLayouts.measure(prepared, Float.NaN));
    }

    /** The lines of {@code prepared} laid out at its natural size, in dp. */
    private static float[] lines(Object prepared) {
        long size = TextLayouts.measure(prepared, Float.NaN);
        float width = Float.intBitsToFloat((int) (size >>> 32));
        Object layout = TextLayouts.layout(prepared, width, Float.intBitsToFloat((int) size));
        return TextLayouts.lines(layout, DENSITY);
    }

    private static String smallerRun() {
        float[][] runs = {{0, 2, 48, 48}, {2, 8, 17, 17}};
        float with = height(prepare("13 cards", runs, 48, 48));
        if (Math.abs(with - 48) > 0.5f) return "the line is " + with + " tall, not the strut's 48";
        return null;
    }

    private static String inlineCode() {
        String text = "Press Ctrl+K to search";
        float[][] body = {{0, text.length(), 16, 24}};
        float[][] code = {{0, 6, 16, 24}, {6, 12, 14, 24}, {12, text.length(), 16, 24}};
        float[] plain = lines(prepare(text, body, 16, 24));
        float[] mixed = lines(prepare(text, code, 16, 24));
        // Line boxes: top, height, ascent and descent of the one line.
        for (int i : new int[] {3, 5, 6, 7}) {
            if (Math.abs(plain[i] - mixed[i]) > 0.01f) {
                return "line float " + i + " is " + mixed[i] + ", the plain text's " + plain[i];
            }
        }
        return null;
    }

    private static String oneSize() {
        String text = "The quick brown fox jumps over the lazy dog, and then it keeps running far away.";
        float[][] runs = {{0, text.length(), 16, 24}};
        float[] without = lines(prepare(text, runs, 16, 0));
        float[] with = lines(prepare(text, runs, 16, 24));
        if (!Arrays.equals(without, with)) return Arrays.toString(with) + " != " + Arrays.toString(without);
        return null;
    }

    private static String largerRun() {
        String text = "small BIG";
        float[][] runs = {{0, 6, 16, 24}, {6, 9, 32, 40}};
        float[] without = lines(prepare(text, runs, 16, 0));
        float[] with = lines(prepare(text, runs, 16, 24));
        if (!Arrays.equals(without, with)) return Arrays.toString(with) + " != " + Arrays.toString(without);
        return null;
    }
}
