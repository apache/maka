package com.longbridge.nsh;

/**
 * Coverage for the keys that scroll a page nothing in which has the focus:
 * which keys do, in which direction and how far, as on the desktops
 * ({@code nsh_core::scroll}). Plain JDK, no Android APIs:
 *
 * <pre>
 * javac -d target/java-tests \
 *   crates/nsh-platform-android/java/com/longbridge/nsh/ArrowEntry.java \
 *   crates/nsh-platform-android/java/com/longbridge/nsh/ScrollKeys.java \
 *   crates/nsh-platform-android/tests/java/com/longbridge/nsh/ScrollKeysTest.java
 * java -cp target/java-tests com.longbridge.nsh.ScrollKeysTest
 * </pre>
 */
public final class ScrollKeysTest {
    private static final int ENTER = 66;

    public static void main(String[] args) {
        check("Down is a line", move(ArrowEntry.DPAD_DOWN) == ScrollKeys.LINE);
        check("Left is a line", move(ArrowEntry.DPAD_LEFT) == ScrollKeys.LINE);
        check("Page Down is a page", move(ScrollKeys.PAGE_DOWN) == ScrollKeys.PAGE);
        check("Space is a page", move(ScrollKeys.SPACE) == ScrollKeys.PAGE);
        check("End is the edge", move(ScrollKeys.END) == ScrollKeys.EDGE);
        check("Enter scrolls nothing", move(ENTER) == ScrollKeys.NONE);

        // Combinations are shortcuts, but for Shift+Space and Ctrl+Home / Ctrl+End.
        check("Shift+Space is a page", ScrollKeys.move(ScrollKeys.SPACE, true, false, false) == ScrollKeys.PAGE);
        check("Shift+Down is no scroll", ScrollKeys.move(ArrowEntry.DPAD_DOWN, true, false, false) == ScrollKeys.NONE);
        check("Ctrl+End is the edge", ScrollKeys.move(ScrollKeys.END, false, true, false) == ScrollKeys.EDGE);
        check("Ctrl+Space is no scroll", ScrollKeys.move(ScrollKeys.SPACE, false, true, false) == ScrollKeys.NONE);
        check("Alt+Left is no scroll", ScrollKeys.move(ArrowEntry.DPAD_LEFT, false, false, true) == ScrollKeys.NONE);

        check("Down goes on", ScrollKeys.sign(ArrowEntry.DPAD_DOWN, false) == 1);
        check("Up goes back", ScrollKeys.sign(ArrowEntry.DPAD_UP, false) == -1);
        check("Space goes on", ScrollKeys.sign(ScrollKeys.SPACE, false) == 1);
        check("Shift+Space goes back", ScrollKeys.sign(ScrollKeys.SPACE, true) == -1);
        check("Home goes back", ScrollKeys.sign(ScrollKeys.HOME, false) == -1);
        check("Right is across", ScrollKeys.across(ArrowEntry.DPAD_RIGHT));
        check("Page Down is not across", !ScrollKeys.across(ScrollKeys.PAGE_DOWN));

        // At a density of 2: a viewport of 1000 px over 5000 px of room.
        check("a line", ScrollKeys.target(ScrollKeys.LINE, 1, 100, 1000, 5000, 2) == 180);
        check("a page", ScrollKeys.target(ScrollKeys.PAGE, 1, 100, 1000, 5000, 2) == 975);
        check("a page of a tiny view is a line", ScrollKeys.target(ScrollKeys.PAGE, 1, 0, 40, 5000, 2) == 80);
        check("not past the start", ScrollKeys.target(ScrollKeys.PAGE, -1, 100, 1000, 5000, 2) == 0);
        check("not past the end", ScrollKeys.target(ScrollKeys.PAGE, 1, 4900, 1000, 5000, 2) == 5000);
        // A page of 1949.5 px: as far back as it went.
        int there = ScrollKeys.target(ScrollKeys.PAGE, 1, 0, 2228, 5000, 2);
        check("a page back", ScrollKeys.target(ScrollKeys.PAGE, -1, there, 2228, 5000, 2) == 0);
        check("the end", ScrollKeys.target(ScrollKeys.EDGE, 1, 100, 1000, 5000, 2) == 5000);
        check("the start", ScrollKeys.target(ScrollKeys.EDGE, -1, 100, 1000, 5000, 2) == 0);
        System.out.println("ScrollKeysTest passed");
    }

    private static int move(int code) {
        return ScrollKeys.move(code, false, false, false);
    }

    private static void check(String name, boolean ok) {
        if (!ok) throw new AssertionError(name);
    }
}
