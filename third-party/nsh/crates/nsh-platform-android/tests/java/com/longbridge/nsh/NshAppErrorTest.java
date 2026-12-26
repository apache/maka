package com.longbridge.nsh;

/**
 * Coverage for an app error's kinds as native code sends them, which of them are fatal, and the text the error listener
 * gets. Plain JDK, no Android APIs, so it runs on a developer machine or in CI without a device:
 *
 * <pre>
 * javac -d target/java-tests \
 *   crates/nsh-platform-android/java/com/longbridge/nsh/NshAppError.java \
 *   crates/nsh-platform-android/tests/java/com/longbridge/nsh/NshAppErrorTest.java
 * java -cp target/java-tests com.longbridge.nsh.NshAppErrorTest
 * </pre>
 */
public final class NshAppErrorTest {
    public static void main(String[] args) {
        kind(NshAppError.LOAD, NshAppError.Kind.LOAD, true);
        kind(NshAppError.UNCAUGHT, NshAppError.Kind.UNCAUGHT, false);
        kind(NshAppError.STOPPED, NshAppError.Kind.STOPPED, true);
        kind(NshAppError.HOT_UPDATE, NshAppError.Kind.HOT_UPDATE, false);
        kind(NshAppError.ASSET, NshAppError.Kind.ASSET, false);
        kind(99, NshAppError.Kind.UNCAUGHT, false);
        kind(-1, NshAppError.Kind.UNCAUGHT, false);

        NshAppError thrown = new NshAppError(NshAppError.Kind.UNCAUGHT, "Error: boom", "    at fail (App.tsx:5:9)\n");
        check("the text is the message and the stack",
                "Error: boom\n    at fail (App.tsx:5:9)\n".equals(thrown.text()));
        NshAppError refused = new NshAppError(NshAppError.Kind.LOAD, "cannot read bundle", null);
        check("the text without a stack is the message", "cannot read bundle".equals(refused.text()));

        System.out.println("NshAppErrorTest: kinds, fatal errors and text passed");
    }

    private static void kind(int value, NshAppError.Kind expected, boolean fatal) {
        NshAppError error = new NshAppError(NshAppError.kind(value), "x", null);
        check(value + " is " + expected, error.kind == expected);
        check(expected + (fatal ? " is fatal" : " is not fatal"), error.isFatal() == fatal);
    }

    private static void check(String name, boolean ok) {
        if (!ok) throw new AssertionError(name);
    }
}
