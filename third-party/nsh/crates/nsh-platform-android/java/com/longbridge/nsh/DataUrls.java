package com.longbridge.nsh;

import java.io.ByteArrayOutputStream;
import java.nio.charset.StandardCharsets;

/** The bytes of a {@code data:} URL's body ({@link WebDownloads}), with no Android class: the JVM tests load it. */
final class DataUrls {
    private DataUrls() {}

    /**
     * {@code s} as bytes: each percent-escape the byte it names (so {@code %FF} is one byte, whatever it would be as
     * UTF-8), the other characters as UTF-8.
     */
    static byte[] percentDecoded(String s) {
        ByteArrayOutputStream out = new ByteArrayOutputStream(s.length());
        for (int i = 0; i < s.length(); ) {
            if (s.charAt(i) == '%' && i + 2 < s.length()) {
                int high = Character.digit(s.charAt(i + 1), 16), low = Character.digit(s.charAt(i + 2), 16);
                if (high >= 0 && low >= 0) {
                    out.write(high << 4 | low);
                    i += 3;
                    continue;
                }
            }
            int codePoint = s.codePointAt(i);
            byte[] utf8 = new String(Character.toChars(codePoint)).getBytes(StandardCharsets.UTF_8);
            out.write(utf8, 0, utf8.length);
            i += Character.charCount(codePoint);
        }
        return out.toByteArray();
    }
}
