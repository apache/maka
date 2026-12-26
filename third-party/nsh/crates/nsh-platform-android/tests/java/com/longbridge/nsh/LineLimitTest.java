package com.longbridge.nsh;

/**
 * A line limit cut without an ellipsis (`text-clip`), which {@code StaticLayout} lays out past: only the lines it
 * keeps are reported, an attachment past them is cut off and a point below them hits the last one shown. With an
 * ellipsis, or without a limit, nothing changes.
 *
 * <p>An instrumentation on a device or emulator, built and run as {@link SelectionGeometryTest} (package
 * {@code com.longbridge.nsh.linelimittest}). It prints {@code PASS} or {@code FAIL} per check and {@code ok} when all
 * pass.
 */
public final class LineLimitTest extends android.app.Instrumentation {
    private static final String TEXT = "The quick brown fox jumps over the lazy dog and keeps running far away";
    private static final float DENSITY = 2.5f;
    /** `EllipsizeMode`'s encoding in `text.rs`. */
    private static final int TAIL = 0, CLIP = 3;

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
        failed += run("a clipped line limit reports only its lines", LineLimitTest::clippedLines);
        failed += run("an attachment past a clipped limit is cut off", LineLimitTest::clippedAttachment);
        failed += run("a point below a clipped limit hits its last line", LineLimitTest::clippedHit);
        failed += run("an ellipsized limit and no limit are unchanged", LineLimitTest::unchanged);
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

    /** {@link #TEXT} in one 16dp run with a 24dp line height, `maxLines` lines cut by {@code ellipsize}. */
    private static Object prepare(int maxLines, int ellipsize, float[] attachments) {
        int[] ints = {0, TEXT.length(), 400, 0, 0xff000000, 0, -1, -1, 0, 0, 0, -1};
        float[] floats = {16, 24, 0, 0, 0, 0, 0, 0, 0};
        return TextLayouts.prepare(TEXT, ints, floats, new String[0], TextLayouts.ALIGN_LEFT, maxLines, ellipsize,
                DENSITY, 0, 0, 0, 0, 0, attachments, null, 400, false, 16, 24);
    }

    /** A 160dp wide box 40dp tall: one line fits. */
    private static Object layout(Object prepared) {
        return TextLayouts.layout(prepared, 160, 40);
    }

    private static int lineCount(Object layout) {
        return TextLayouts.lines(layout, DENSITY).length / TextLayouts.LINE_FLOATS;
    }

    private static String clippedLines() {
        Object layout = layout(prepare(1, CLIP, new float[0]));
        int lines = lineCount(layout);
        if (lines != 1) return lines + " lines reported";
        if (TextLayouts.shownLines((android.text.Layout) layout) != 1) return "shownLines is not 1";
        return null;
    }

    private static String clippedAttachment() {
        // A 10dp square on "far", on a line the limit hides, without a baseline of its own or a baseline shift.
        int at = TEXT.indexOf("far");
        float[] attachment = {at, 10, 10, TextLayouts.Attachment.BASELINE, -1, 0};
        float[] points = TextLayouts.attachments(layout(prepare(1, CLIP, attachment)), DENSITY);
        if (points.length != 2) return points.length / 2 + " attachments";
        if (!Float.isNaN(points[0]) || !Float.isNaN(points[1])) {
            return "it is placed at " + points[0] + ", " + points[1];
        }
        return null;
    }

    private static String clippedHit() {
        Object layout = layout(prepare(1, CLIP, new float[0]));
        float[] lines = TextLayouts.lines(layout, DENSITY);
        int firstEnd = (int) lines[1];
        // Halfway down a second line's height.
        int offset = TextLayouts.hitOffset(TextLayouts.hitTest(layout, 10, 36, DENSITY));
        if (offset > firstEnd) return "hit offset " + offset + " is past the shown line's end " + firstEnd;
        return null;
    }

    private static String unchanged() {
        int ellipsized = lineCount(layout(prepare(1, TAIL, new float[0])));
        if (ellipsized != 1) return "an ellipsized limit reports " + ellipsized + " lines";
        int all = lineCount(layout(prepare(0, TAIL, new float[0])));
        if (all < 3) return "no limit reports " + all + " lines";
        return null;
    }
}
