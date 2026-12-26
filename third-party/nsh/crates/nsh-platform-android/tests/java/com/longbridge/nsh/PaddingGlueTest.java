package com.longbridge.nsh;

/**
 * Copies and screen readers leave out the synthetic U+2060 that glues a padded inline span to its zero-height
 * padding attachments, while a U+2060 the text itself carries stays. Ranges are still UTF-16 offsets in the whole
 * laid-out text: one can start or end between the glue and the attachment beside it.
 *
 * <p>An instrumentation on a device or emulator, built and run as {@link SelectionGeometryTest} (package
 * {@code com.longbridge.nsh.paddinggluetest}). It prints {@code PASS} or {@code FAIL} per check and {@code ok} when
 * all pass.
 */
public final class PaddingGlueTest extends android.app.Instrumentation {
    /** {@code "a [padding]code[padding] z"}: empty attachments at 2 and 9, their glue at 3 and 8. */
    private static final String PADDED = "a \uFFFC\u2060code\u2060\uFFFC z";
    /** The same shape around a nonzero attachment (an inline image or view): its glue-looking characters are the app's. */
    private static final String IMAGE = "x\uFFFC\u2060image\u2060\uFFFCy";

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
        failed += run("copies and screen readers leave padding glue out", PaddingGlueTest::paddedSpan);
        failed += run("ranges ending between glue and attachments stay unglued", PaddingGlueTest::partialRanges);
        failed += run("a user's own word joiner stays", PaddingGlueTest::userJoiner);
        failed += run("word joiners beside nonempty attachments stay", PaddingGlueTest::nonemptyAttachments);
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
     * {@code text} prepared as the engine prepares it, with attachments of
     * {@code height} dp at {@code at}.
     */
    private static CharSequence attachments(String text, int height, int... at) {
        float[] encoded = new float[at.length * 6];
        for (int i = 0; i < at.length; i++) {
            int o = i * 6;
            encoded[o] = at[i];
            encoded[o + 1] = 6;
            encoded[o + 2] = height;
            encoded[o + 3] = TextLayouts.Attachment.BASELINE;
            encoded[o + 4] = -1;
            encoded[o + 5] = 0;
        }
        int[] ints = {0, text.length(), 400, 0, 0xff000000, 0, -1, -1, 0, 0, 0, -1};
        float[] floats = {16, 0, 0, 0, 0, 0, 0, 0, 0};
        TextLayouts.Prepared prepared = (TextLayouts.Prepared) TextLayouts.prepare(text, ints, floats, new String[0],
                TextLayouts.ALIGN_LEFT, 0, 0, 2.5f, 0, 0, 0, 0, 0, encoded, null, 400, false, 16, 0);
        return prepared.text;
    }

    /** Both extraction paths give {@code expected} for {@code start..end}. */
    private static String check(String what, CharSequence text, int start, int end, String expected) {
        String copied = TextLayouts.copied(text, start, end, TextLayouts.NO_COPIES, TextLayouts.NO_COPY_TEXTS);
        if (!expected.equals(copied)) {
            return what + " copied \"" + printable(copied) + "\", expected \"" + printable(expected) + "\"";
        }
        String shown = TextLayouts.shown(text, start, end);
        if (!expected.equals(shown)) {
            return what + " read \"" + printable(shown) + "\", expected \"" + printable(expected) + "\"";
        }
        return null;
    }

    private static String printable(String text) {
        return text.replace("\uFFFC", "\\uFFFC").replace("\u2060", "\\u2060");
    }

    private static String paddedSpan() {
        return check("a padded inline span", attachments(PADDED, 0, 2, 9), 0, PADDED.length(), "a code z");
    }

    private static String partialRanges() {
        CharSequence text = attachments(PADDED, 0, 2, 9);
        int[][] ranges = {
            {3, 9}, // Both joiners, neither attachment.
            {2, 10}, // The whole synthetic padding.
            {4, 8}, // Only the span's characters.
        };
        for (int[] range : ranges) {
            String problem = check("range " + range[0] + ".." + range[1], text, range[0], range[1], "code");
            if (problem != null) return problem;
        }
        int[][] glueOnly = {
            {3, 4}, // Leading glue without its attachment.
            {8, 9}, // Trailing glue without its attachment.
        };
        for (int[] range : glueOnly) {
            String problem = check("range " + range[0] + ".." + range[1], text, range[0], range[1], "");
            if (problem != null) return problem;
        }
        return null;
    }

    private static String userJoiner() {
        String own = "a\u2060b";
        String problem = check("an unspanned word joiner", own, 0, own.length(), own);
        if (problem != null) return problem;

        // Padding later in the same text does not make every U+2060 synthetic.
        String mixed = "a\u2060b \uFFFC\u2060code\u2060\uFFFC";
        return check("a word joiner before padded text", attachments(mixed, 0, 4, 11), 0, mixed.length(),
                "a\u2060b code");
    }

    private static String nonemptyAttachments() {
        return check("an inline image's neighboring word joiners", attachments(IMAGE, 8, 1, 9), 0, IMAGE.length(),
                "x\u2060image\u2060y");
    }
}
