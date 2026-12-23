package com.longbridge.nsh;

import java.text.DecimalFormatSymbols;
import java.util.Locale;

/**
 * The characters a numeric keyboard type ({@code number-pad}, {@code decimal-pad}, {@code numeric},
 * {@code numbers-and-punctuation}) types, and where a sign and a decimal point may go: plain JDK, for
 * {@link NumberKeys} and its JDK test.
 *
 * <p>TextView's own number key listener (DigitsKeyListener without a locale, what {@code setInputType} gives unless
 * the field has IME hint locales) takes only {@code .} as the decimal point, so in a locale whose decimal separator
 * is a comma {@code 8,50} became {@code 850}. Here the decimal point is {@code .} or the locale's own separator
 * ({@code ,} in pt-BR, {@code ٫} in Arabic): the keyboard can show either key and the app parses the text itself. A
 * locale that writes {@code .} takes no comma, as before: there it is the grouping separator, dropped, so
 * {@code 1,234.50} stays {@code 1234.50}.
 */
final class NumericChars {
    private NumericChars() {}

    static final String SIGNS = "-+";

    /** The decimal points: {@code .} and {@code locale}'s separator. */
    static String decimalPoints(Locale locale) {
        char separator = DecimalFormatSymbols.getInstance(locale).getDecimalSeparator();
        return separator == '.' ? "." : "." + separator;
    }

    /** The characters typed: digits, a sign if {@code sign}, the decimal points if {@code decimal}. */
    static char[] accepted(boolean sign, boolean decimal, String points) {
        return ("0123456789" + (sign ? SIGNS : "") + (decimal ? points : "")).toCharArray();
    }

    /**
     * Which characters of {@code source[start, end)} to drop, put in place of {@code dest[dstart, dend)}: as
     * DigitsKeyListener does, one sign and only at the very start, one decimal point. {@code null} keeps them all.
     */
    static boolean[] drops(CharSequence source, int start, int end, CharSequence dest, int dstart, int dend,
                           boolean sign, boolean decimal, String points) {
        int signAt = -1, pointAt = -1;
        for (int i = 0; i < dstart; i++) {
            char c = dest.charAt(i);
            if (sign && SIGNS.indexOf(c) >= 0) signAt = i;
            else if (decimal && points.indexOf(c) >= 0) pointAt = i;
        }
        boolean[] drop = null;
        for (int i = dend; i < dest.length(); i++) {
            char c = dest.charAt(i);
            // Nothing goes before a sign.
            if (sign && SIGNS.indexOf(c) >= 0) {
                drop = new boolean[end - start];
                java.util.Arrays.fill(drop, true);
                return drop;
            }
            if (decimal && points.indexOf(c) >= 0) pointAt = i;
        }
        for (int i = end - 1; i >= start; i--) {
            char c = source.charAt(i);
            boolean strip = false;
            if (sign && SIGNS.indexOf(c) >= 0) {
                if (i != start || dstart != 0 || signAt >= 0) strip = true;
                else signAt = i;
            } else if (decimal && points.indexOf(c) >= 0) {
                if (pointAt >= 0) strip = true;
                else pointAt = i;
            }
            if (strip) {
                if (drop == null) drop = new boolean[end - start];
                drop[i - start] = true;
            }
        }
        return drop;
    }
}
