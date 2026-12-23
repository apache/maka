package com.longbridge.nsh;

import java.util.Arrays;
import java.util.Collections;

/**
 * Coverage for what of a share's text reaches the app, and for which apps take text at all. Plain JDK, no Android
 * APIs, so it runs on a developer machine or in CI without a device:
 *
 * <pre>
 * javac -d target/java-tests \
 *   crates/nsh-platform-android/java/com/longbridge/nsh/ShareText.java \
 *   crates/nsh-platform-android/tests/java/com/longbridge/nsh/ShareTextTest.java
 * java -cp target/java-tests com.longbridge.nsh.ShareTextTest
 * </pre>
 */
public final class ShareTextTest {
    public static void main(String[] args) {
        check("an app accepting text/plain takes text", ShareText.accepts(Arrays.asList("text/plain")));
        check("text/* takes text", ShareText.accepts(Arrays.asList("text/*")));
        check("*/* takes text", ShareText.accepts(Collections.singletonList("*/*")));
        check("an app accepting images only takes no text",
                !ShareText.accepts(Arrays.asList("image/png", "application/pdf")));
        check("an app accepting nothing takes no text", !ShareText.accepts(Collections.emptyList()));

        check("text keeps its content, trimmed", "Hello\nworld".equals(ShareText.text("  Hello\nworld \n")));
        check("no text is no share", ShareText.text(null) == null);
        check("blank text is no share", ShareText.text(" \n\t ") == null);
        check("empty text is no share", ShareText.text("") == null);

        StringBuilder longText = new StringBuilder();
        for (int i = 0; i < ShareText.MAX_TEXT + 100; i++) longText.append('a');
        check("long text is cut", ShareText.text(longText.toString()).length() == ShareText.MAX_TEXT);

        // A cut never leaves half a surrogate pair: it shortens by one instead.
        String pairs = repeat('a', ShareText.MAX_TEXT - 1) + "\uD83D\uDE00" + "b";
        String cut = ShareText.text(pairs);
        check("cut text ends on a character", cut.length() == ShareText.MAX_TEXT - 1);
        check("cut text has no lone surrogate", !Character.isHighSurrogate(cut.charAt(cut.length() - 1)));

        check("no subject is an empty one", "".equals(ShareText.subject(null)));
        check("a subject is trimmed", "A title".equals(ShareText.subject(" A title ")));
        check("a long subject is cut", ShareText.subject(repeat('s', ShareText.MAX_SUBJECT + 5)).length()
                == ShareText.MAX_SUBJECT);

        System.out.println("ShareTextTest: text acceptance, trimming and bounds passed");
    }

    private static String repeat(char c, int count) {
        StringBuilder s = new StringBuilder(count);
        for (int i = 0; i < count; i++) s.append(c);
        return s.toString();
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }
}
