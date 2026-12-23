package com.longbridge.nsh;

import java.util.Locale;

/**
 * Coverage for {@link NumericChars}, what a numeric keyboard type's field takes (#6271: {@code 8,50} in pt-BR became
 * {@code 850}). Plain JDK:
 *
 * <pre>
 * javac -d target/java-tests crates/nsh-platform-android/java/com/longbridge/nsh/NumericChars.java \
 *   crates/nsh-platform-android/tests/java/com/longbridge/nsh/NumericCharsTest.java
 * java -cp target/java-tests com.longbridge.nsh.NumericCharsTest
 * </pre>
 */
public final class NumericCharsTest {
    public static void main(String[] args) {
        String br = NumericChars.decimalPoints(Locale.forLanguageTag("pt-BR"));
        String us = NumericChars.decimalPoints(Locale.US);
        String ar = NumericChars.decimalPoints(Locale.forLanguageTag("ar-EG"));
        check("pt-BR takes a dot and a comma", br.equals(".,"));
        check("en-US takes only a dot", us.equals("."));
        check("a locale's own separator", ar.equals(".\u066b"));

        // The characters: `number-pad` only digits; `decimal-pad` digits and points; `numeric` a sign too.
        check("number-pad", new String(NumericChars.accepted(false, false, br)).equals("0123456789"));
        check("decimal-pad", new String(NumericChars.accepted(false, true, br)).equals("0123456789.,"));
        check("numeric", new String(NumericChars.accepted(true, true, br)).equals("0123456789-+.,"));

        // Typed one key at a time, as the keyboard does, and all at once, as a paste or `app.type` does.
        check("8,50 typed", type("", "8,50", false, true, br).equals("8,50"));
        check("8.50 typed", type("", "8.50", false, true, br).equals("8.50"));
        check("8,50 pasted", insert("", 0, 0, "8,50", false, true, br).equals("8,50"));
        check("-8,50 with a sign", type("", "-8,50", true, true, br).equals("-8,50"));

        // One decimal point, whichever it is.
        check("a second comma is dropped", type("", "8,5,0", false, true, br).equals("8,50"));
        check("a dot after a comma is dropped", type("", "8,5.0", false, true, br).equals("8,50"));
        // As DigitsKeyListener: the last point of a paste stays.
        check("a pasted second point is dropped", insert("", 0, 0, "1.2,3", false, true, br).equals("12,3"));
        check("a point before an existing one is dropped", insert("12,5", 1, 1, ",", false, true, br).equals("12,5"));
        check("replacing the point takes a new one", insert("12,5", 2, 3, ".", false, true, br).equals("12.5"));

        // One sign, only at the start.
        check("a sign after a digit is dropped", type("", "8-", true, true, br).equals("8"));
        check("a second sign is dropped", type("", "--8", true, true, br).equals("-8"));
        check("nothing goes before a sign", insert("-8", 0, 0, "1", true, true, br).equals("-8"));
        check("no sign without the flag", NumericChars.drops("-", 0, 1, "", 0, 0, false, true, br) == null);

        // en-US: a comma is not a point (NumberKeyListener drops it), so `1,234.50` keeps its dot.
        check("en-US keeps the dot after a grouping comma", type("", "1234.50", false, true, us).equals("1234.50"));
        check("en-US decimal-pad has no comma", new String(NumericChars.accepted(false, true, us)).equals("0123456789."));

        // Characters not accepted are NumberKeyListener's to drop, not these rules': they pass through here.
        check("other characters are kept by the rules", NumericChars.drops("a", 0, 1, "", 0, 0, true, true, br) == null);

        System.out.println("NumericCharsTest: ok");
    }

    /** {@code keys} typed one at a time at the end of {@code text}. */
    private static String type(String text, String keys, boolean sign, boolean decimal, String points) {
        for (char key : keys.toCharArray()) text = insert(text, text.length(), text.length(), String.valueOf(key), sign,
                decimal, points);
        return text;
    }

    /** {@code source} put in place of {@code text[from, to)}, after the rules. */
    private static String insert(String text, int from, int to, String source, boolean sign, boolean decimal,
                                 String points) {
        boolean[] drop = NumericChars.drops(source, 0, source.length(), text, from, to, sign, decimal, points);
        StringBuilder kept = new StringBuilder();
        for (int i = 0; i < source.length(); i++) if (drop == null || !drop[i]) kept.append(source.charAt(i));
        return text.substring(0, from) + kept + text.substring(to);
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }
}
