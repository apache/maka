package com.longbridge.nsh;

import android.text.StaticLayout;

/**
 * An end ellipsis follows no whitespace: a cut line that {@code StaticLayout} ends after a space ("the catalogue
 * …") is laid out again and ends at the word ("the catalogue…"). A cut anywhere else is left as it was.
 *
 * <p>An instrumentation on a device or emulator, built and run as {@link SelectionGeometryTest} (package
 * {@code com.longbridge.nsh.ellipsisspacetest}). It prints {@code PASS} or {@code FAIL} per check and {@code ok} when
 * all pass.
 */
public final class EllipsisSpaceTest extends android.app.Instrumentation {
    /** The repro of #4681, then a run of spaces and narrow letters after it, which a gap would let in. */
    private static final String[] TEXTS = {
        "Cache layer for the catalogue service",
        "catalogue    ill  lilt lit it iii all",
        "Cache layer for the catalogue service and the\tdetails of it all",
    };
    private static final float DENSITY = 2.5f;
    /** `EllipsizeMode`'s encoding in `text.rs`. */
    private static final int TAIL = 0;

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
        failed += run("no end ellipsis follows whitespace, and the cut stays at the word", this::atTheWord);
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

    private static TextLayouts.Prepared prepare(String text, int maxLines) {
        int[] ints = {0, text.length(), 600, 0, 0xff000000, 0, -1, -1, 0, 0, 0, -1};
        float[] floats = {17, 24, 0, 0, 0, 0, 0, 0, 0};
        return (TextLayouts.Prepared) TextLayouts.prepare(text, ints, floats, new String[0], TextLayouts.ALIGN_LEFT,
                maxLines, TAIL, DENSITY, 0, 0, 0, 0, 0, new float[0], null, 400, false, 17, 24);
    }

    /** Where the last line's ellipsis starts in the text, or -1 when that line has none. */
    private static int cutOf(StaticLayout l) {
        int last = l.getLineCount() - 1;
        return last < 0 || l.getEllipsisCount(last) == 0 ? -1 : l.getLineStart(last) + l.getEllipsisStart(last);
    }

    private String atTheWord() {
        int after = 0, other = 0;
        for (String text : TEXTS) {
            for (int maxLines = 1; maxLines <= 2; maxLines++) {
                TextLayouts.Prepared p = prepare(text, maxLines);
                // Every width from a few letters to the whole text, a pixel apart.
                for (int w = 100; w <= 900; w++) {
                    int plain = cutOf(p.buildOnce(p.text, w, w));
                    StaticLayout fixed = p.layout(w);
                    int cut = cutOf(fixed);
                    String at = "'" + text + "' in " + maxLines + " lines at " + w + "px: ";
                    if (plain <= 0) {
                        if (cut != plain) return at + "cut " + plain + " moved to " + cut;
                        continue;
                    }
                    int word = plain;
                    while (word > 0 && (Character.isWhitespace(text.charAt(word - 1)) || Character.isSpaceChar(text.charAt(word - 1)))) word--;
                    if (word == plain) {
                        other++;
                        if (cut != plain) return at + "cut " + plain + " moved to " + cut;
                        continue;
                    }
                    after++;
                    if (cut != word) return at + "cut after whitespace at " + plain + ", then at " + cut + " (word ends at " + word + ")";
                    int last = fixed.getLineCount() - 1;
                    if (fixed.getLineWidth(last) > w) return at + "the line is " + fixed.getLineWidth(last) + "px wide";
                }
            }
        }
        if (after < 20 || other < 20) {
            return "only " + after + " cuts after whitespace and " + other + " elsewhere: the check proves nothing";
        }
        report.append("  cut after whitespace ").append(after).append(" times, elsewhere ").append(other).append('\n');
        return null;
    }
}
