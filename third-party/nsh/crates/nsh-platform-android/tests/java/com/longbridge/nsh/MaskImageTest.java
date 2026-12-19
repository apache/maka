package com.longbridge.nsh;

import java.io.PrintWriter;
import java.io.StringWriter;
import java.util.ArrayList;
import java.util.List;
import java.util.spi.ToolProvider;

/**
 * Every owner of a {@link Decor} must mask its whole draw, not just its background or children.
 * As in {@link LazyPathsTest}, inspect the compiled methods: the plain JDK cannot load Android views.
 *
 * <pre>
 * javac --release 17 -classpath $ANDROID_HOME/platforms/android-35/android.jar -d target/java-tests \
 *   $(find crates/nsh-platform-android/java crates/nsh-platform-android/tests/java -name '*.java')
 * java -cp target/java-tests com.longbridge.nsh.MaskImageTest
 * </pre>
 */
public final class MaskImageTest {
    public static void main(String[] args) {
        String decor = bytecode("Decor");
        String clipped = method(decor, "drawClipped(");
        String masked = method(decor, "drawMasked(");
        List<String> failures = new ArrayList<>();
        boolean shared = clipped.contains("drawMasked:") && !clipped.contains("Runnable.run:");
        for (String name : List.of("Box", "ScrollBox", "TextBox", "ImageBox", "InputBox", "StackBox")) {
            String view = bytecode(name);
            String draw = method(view, "draw(android.graphics.Canvas);");
            boolean local = view.contains("Decor.drawMasked:");
            if (!draw.contains("Decor.drawClipped:") || (!shared && !local)) failures.add(name + " bypasses the mask");
            if (shared && local) failures.add(name + " masks twice");
        }

        // getDrawingRect is the owner's viewport in canvas coordinates, including its own scroll
        // offset, not that of ScrollBox's scroller or InputBox's EditText.
        if (!ordered(masked, "View.getDrawingRect:", "Rect.left:", "Rect.top:", "Rect.right:", "Rect.bottom:",
                "Canvas.saveLayer:")) failures.add("layer does not follow the viewport");
        if (!ordered(masked, "Rect.isEmpty:", "ifeq", "return", "Canvas.saveLayer:")) {
            failures.add("empty viewport opens a layer");
        }
        if (!ordered(masked, "masks:", "arraylength", "ifne", "Runnable.run:", "return", "Canvas.saveLayer:")) {
            failures.add("unmasked draw does not bypass layer setup");
        }
        if (!ordered(masked, "Canvas.saveLayer:", "Canvas.clipRect:", "Runnable.run:", "drawMask:",
                "Canvas.restoreToCount:")) {
            failures.add("mask must clip and follow the whole draw within its own layer");
        }
        String mask = method(decor, "drawMask(");
        if (!mask.contains("Canvas.drawPaint:") || mask.contains("Canvas.drawRect:")) {
            failures.add("drawMask must paint the whole clipped layer so rotated views do not leak");
        }
        if (!failures.isEmpty()) throw new AssertionError(String.join("; ", failures));
        System.out.println("MaskImageTest: all passed");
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
