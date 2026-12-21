package com.longbridge.nsh;

/**
 * The handles of a selection are its {@code selectionColor} made opaque (Rust's
 * {@code nsh_core::selection::handle_color}): as solid as the theme's under a translucent highlight
 * ({@code selection:bg-primary/20}), and hidden with a transparent one, which a code field sets to show no selection of
 * the platform's. Plain JDK:
 *
 * <pre>
 * javac -d target/java-tests crates/nsh-platform-android/java/com/longbridge/nsh/SelectionColors.java \
 *   crates/nsh-platform-android/tests/java/com/longbridge/nsh/SelectionColorsTest.java
 * java -cp target/java-tests com.longbridge.nsh.SelectionColorsTest
 * </pre>
 */
public final class SelectionColorsTest {
    public static void main(String[] args) {
        check("a translucent color's handles are opaque", SelectionColors.handle(0x332563eb) == 0xff2563eb);
        check("an almost transparent color's too", SelectionColors.handle(0x012563eb) == 0xff2563eb);
        check("an opaque color's are the color", SelectionColors.handle(0xff2563eb) == 0xff2563eb);
        check("a transparent color hides them", SelectionColors.handle(0x002563eb) == 0x002563eb);
        System.out.println("ok");
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }
}
