package com.longbridge.nsh;

import java.io.PrintWriter;
import java.io.StringWriter;
import java.util.ArrayList;
import java.util.List;
import java.util.spi.ToolProvider;

/**
 * `fadingEdgeLength`: the fades follow the core's {@code fading_edges} (its tests' cases), and every scroll view
 * draws its content through them, before its scroll bars. As in {@link MaskImageTest}, the drawing is checked in
 * the compiled methods: the plain JDK cannot load Android views.
 *
 * <pre>
 * javac --release 17 -classpath $ANDROID_HOME/platforms/android-35/android.jar -d target/java-tests \
 *   $(find crates/nsh-platform-android/java crates/nsh-platform-android/tests/java -name '*.java')
 * java -cp target/java-tests com.longbridge.nsh.FadingEdgesTest
 * </pre>
 */
public final class FadingEdgesTest {
    private static final List<String> failures = new ArrayList<>();

    public static void main(String[] args) {
        float[] f = new float[4];
        // 100 long over 300 of content (range 200), 12 at the top and 20 at the bottom.
        // At the top: nothing above, the whole length below.
        FadingEdges.edges(12, 20, 100, 200, 0, f);
        check("top at offset 0", f[FadingEdges.START_STRENGTH], 0);
        check("bottom length", f[FadingEdges.END_LENGTH], 20);
        check("bottom at offset 0", f[FadingEdges.END_STRENGTH], 1);
        if (FadingEdges.visible(f, FadingEdges.START_LENGTH)) failures.add("no fade above the start");
        // Six down: the top fade is half grown in.
        FadingEdges.edges(12, 20, 100, 200, 6, f);
        check("top half grown", f[FadingEdges.START_STRENGTH], 0.5f);
        // At the end, and overscrolled past it: nothing below.
        FadingEdges.edges(12, 20, 100, 200, 200, f);
        check("bottom at the end", f[FadingEdges.END_STRENGTH], 0);
        FadingEdges.edges(12, 20, 100, 200, 230, f);
        check("bottom overscrolled", f[FadingEdges.END_STRENGTH], 0);
        check("top overscrolled", f[FadingEdges.START_STRENGTH], 1);
        // Ten from the end: half of the bottom's 20.
        FadingEdges.edges(12, 20, 100, 200, 190, f);
        check("bottom near the end", f[FadingEdges.END_STRENGTH], 0.5f);
        // Content that fits fades at neither end.
        FadingEdges.edges(12, 12, 100, 0, 0, f);
        if (FadingEdges.visible(f, FadingEdges.START_LENGTH) || FadingEdges.visible(f, FadingEdges.END_LENGTH)) {
            failures.add("content that fits fades");
        }
        // A length is held to half the viewport.
        FadingEdges.edges(80, 80, 100, 300, 150, f);
        check("start held", f[FadingEdges.START_LENGTH], 50);
        check("end held", f[FadingEdges.END_LENGTH], 50);
        // None at all.
        check("no length", FadingEdges.strength(0, 40), 0);

        // Every scroll view draws its children through the fade; the bars come after, in onDrawForeground.
        for (String scroll : List.of("VScroll", "HScroll", "ZScroll")) {
            String draw = method(bytecode("ScrollBox$" + scroll), "dispatchDraw(android.graphics.Canvas);");
            if (!draw.contains("ScrollBox.drawFaded:")) failures.add(scroll + " does not fade its content");
        }
        String faded = method(bytecode("ScrollBox"), "drawFaded(");
        if (!ordered(faded, "Canvas.saveLayer:", "Runnable.run:", "drawFade:", "Canvas.restoreToCount:",
                "Content.drawLifted:")) {
            failures.add("the content must fade in its own layer, the built-in bar drawn after it");
        }
        if (!failures.isEmpty()) throw new AssertionError(String.join("; ", failures));
        System.out.println("FadingEdgesTest: all passed");
    }

    private static void check(String what, float actual, float expected) {
        if (Math.abs(actual - expected) > 1e-6f) failures.add(what + ": " + actual + " != " + expected);
    }

    private static boolean ordered(String code, String... operations) {
        int at = 0;
        for (String op : operations) {
            at = code.indexOf(op, at);
            if (at < 0) return false;
            at += op.length();
        }
        return true;
    }

    private static String method(String code, String signature) {
        int start = code.indexOf(" void " + signature);
        if (start < 0) throw new AssertionError("missing method: " + signature);
        int end = code.indexOf("\n\n", start);
        return end < 0 ? code.substring(start) : code.substring(start, end);
    }

    private static String bytecode(String name) {
        StringWriter out = new StringWriter();
        PrintWriter writer = new PrintWriter(out);
        int status = ToolProvider.findFirst("javap").orElseThrow().run(writer, writer, "-p", "-c",
                "-classpath", System.getProperty("java.class.path"), "com.longbridge.nsh." + name);
        if (status != 0) throw new AssertionError(out.toString());
        return out.toString().replace("\r\n", "\n");
    }
}
