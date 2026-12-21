package com.longbridge.nsh;

import java.util.List;

/**
 * The text of a share ({@code ACTION_SEND}'s {@code EXTRA_TEXT} and {@code EXTRA_SUBJECT}): whether the app takes it
 * and what of it reaches the app ({@link ShareReceiver}, {@code Application.on("openText")}).
 *
 * <p>Plain JDK, no Android APIs, so its test runs without a device
 * ({@code tests/java/com/longbridge/nsh/ShareTextTest.java}).
 */
final class ShareText {
    /** The longest text taken, in UTF-16 units: a longer one is cut. */
    static final int MAX_TEXT = 100_000;

    /** The longest subject taken, in UTF-16 units. */
    static final int MAX_SUBJECT = 512;

    private ShareText() {}

    /**
     * Whether an app that accepts the MIME types {@code accepted} takes shared text too: the share sheet offers its
     * text to an app that accepts {@code text/plain}, which {@code text/*} and {@code *}{@code /*} cover.
     */
    static boolean accepts(List<String> accepted) {
        for (String type : accepted) {
            if (type.equals("text/plain") || type.equals("text/*") || type.equals("*/*")) return true;
        }
        return false;
    }

    /**
     * The text of a share, or {@code null} when it has none: the leading and trailing whitespace dropped, the rest
     * kept as the sender gave it, at most {@link #MAX_TEXT} UTF-16 units.
     */
    static String text(String text) {
        if (text == null) return null;
        String clean = text.trim();
        if (clean.isEmpty()) return null;
        return cut(clean, MAX_TEXT);
    }

    /**
     * The subject of a share, {@code ""} for none: the leading and trailing whitespace dropped, at most
     * {@link #MAX_SUBJECT} UTF-16 units.
     */
    static String subject(String subject) {
        if (subject == null) return "";
        return cut(subject.trim(), MAX_SUBJECT);
    }

    /** {@code s} cut to at most {@code max} UTF-16 units, never between the halves of a surrogate pair. */
    private static String cut(String s, int max) {
        if (s.length() <= max) return s;
        int end = max;
        if (end > 0 && Character.isHighSurrogate(s.charAt(end - 1))) end--;
        return s.substring(0, end);
    }
}
