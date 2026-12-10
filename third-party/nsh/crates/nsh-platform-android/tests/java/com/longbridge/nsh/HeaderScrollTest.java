package com.longbridge.nsh;

/**
 * Coverage for {@link HeaderScroll}: transparent headers with
 * {@code headerBackgroundOnScroll} stay clear while content rests at its top
 * and show their background once scrolled, following the largest visible scroll
 * view starting at the top of the screen. Plain JDK:
 *
 * <pre>
 * javac -d target/java-tests \
 *   crates/nsh-platform-android/java/com/longbridge/nsh/HeaderScroll.java \
 *   crates/nsh-platform-android/tests/java/com/longbridge/nsh/HeaderScrollTest.java
 * java -cp target/java-tests com.longbridge.nsh.HeaderScrollTest
 * </pre>
 */
public final class HeaderScrollTest {
    public static void main(String[] args) {
        // Scroll offset detection.
        check("negative scrollY is not scrolled", !HeaderScroll.isScrolled(-10));
        check("zero scrollY is not scrolled", !HeaderScroll.isScrolled(0));
        check("positive scrollY is scrolled", HeaderScroll.isScrolled(1));
        check("larger scrollY is scrolled", HeaderScroll.isScrolled(120));

        // Toolbar background color resolution.
        int bg = 0xff1e1b24;
        check("opaque header always uses opaque color at top",
                HeaderScroll.toolbarBackground(false, false, false, bg) == bg);
        check("opaque header with backgroundOnScroll still uses opaque color",
                HeaderScroll.toolbarBackground(false, true, false, bg) == bg);
        check("plain transparent header stays clear at top",
                HeaderScroll.toolbarBackground(true, false, false, bg) == 0);
        check("plain transparent header stays clear when scrolled",
                HeaderScroll.toolbarBackground(true, false, true, bg) == 0);
        check("backgroundOnScroll transparent header stays clear at top",
                HeaderScroll.toolbarBackground(true, true, false, bg) == 0);
        check("backgroundOnScroll transparent header shows background when scrolled",
                HeaderScroll.toolbarBackground(true, true, true, bg) == bg);

        // Candidate scroll view selection at the top of the screen.
        float d = 3.0f; // 3x density (xxhdpi)
        check("full-screen scroll view at y=0 has full area",
                HeaderScroll.visibleAreaAtTop(0, 0, 1080, 2400, 1080, 2400, d) == 1080f * 2400f);
        check("within 0.5dp of top is accepted",
                HeaderScroll.visibleAreaAtTop(0, 1.5f, 1080, 2400, 1080, 2400, d) > 0);
        check("below 0.5dp from top is rejected",
                HeaderScroll.visibleAreaAtTop(0, 2.0f, 1080, 2400, 1080, 2400, d) == 0);
        check("off-screen to the right is rejected",
                HeaderScroll.visibleAreaAtTop(1080, 0, 1080, 2400, 1080, 2400, d) == 0);
        check("partially clipped scroll view uses visible intersection",
                HeaderScroll.visibleAreaAtTop(540, 0, 1080, 2400, 1080, 2400, d) == 540f * 2400f);
        check("zero-sized scroll view is rejected",
                HeaderScroll.visibleAreaAtTop(0, 0, 0, 2400, 1080, 2400, d) == 0);

        System.out.println("HeaderScrollTest: ok");
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }
}
