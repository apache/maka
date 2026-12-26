package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Outline;
import android.graphics.Path;
import android.os.Bundle;
import android.view.View;
import android.view.ViewOutlineProvider;
import java.lang.reflect.Field;

/**
 * Runtime verification that {@link Decor} allocates its native-backed {@link Path} instances lazily on first use,
 * keeps plain rectangular fills and solid uniform borders allocation-free, and reuses {@code shadowHole} and
 * {@code outlineProviderPath} across draws and outline invalidations.
 */
public final class DecorLazyPathsRegression extends Instrumentation {
    private static final int RED = 0xffff0000, BLUE = 0xff0000ff, NONE = 0;

    private final StringBuilder report = new StringBuilder();

    @Override
    public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override
    public void onStart() {
        super.onStart();
        int failed = 0;
        failed += run("fresh Decor allocates no Path, Paint, or Matrix", DecorLazyPathsRegression::freshDecor);
        failed += run("plain rect fill and uniform border allocate no Path", DecorLazyPathsRegression::plainRectDraws);
        failed += run("rounded fill allocates only path and clips corners", DecorLazyPathsRegression::roundedFill);
        failed += run("single-color non-uniform border keeps side null", DecorLazyPathsRegression::singleColorSideBorder);
        failed += run("inset shadow reuses shadowPath and shadowHole", DecorLazyPathsRegression::insetShadowReuse);
        failed += run("clipShape allocates on demand and reuses instance", DecorLazyPathsRegression::clipShapeReuse);
        failed += run("a polygon clip path draws and takes presses inside its fill rule",
                this::clipPolygon);
        failed += run("outline provider skips Path for uniform radii and reuses for odd radii",
                this::outlineProviderReuse);
        report.append(failed == 0 ? "ok" : failed + " failed").append('\n');
        Bundle result = new Bundle();
        result.putString(Instrumentation.REPORT_KEY_STREAMRESULT, report.toString());
        finish(failed == 0 ? Activity.RESULT_OK : Activity.RESULT_CANCELED, result);
    }

    private interface Check {
        String run() throws Exception;
    }

    private int run(String what, Check check) {
        String problem;
        try {
            problem = check.run();
        } catch (Throwable t) {
            problem = t.toString();
        }
        report.append(problem == null ? "PASS " : "FAIL ").append(what)
                .append(problem == null ? "" : ": " + problem).append('\n');
        return problem == null ? 0 : 1;
    }

    private static Object field(Decor d, String name) throws Exception {
        Field f = Decor.class.getDeclaredField(name);
        f.setAccessible(true);
        return f.get(d);
    }

    private static String expectNull(Decor d, String... names) throws Exception {
        for (String name : names) {
            if (field(d, name) != null) return name + " was unexpectedly allocated";
        }
        return null;
    }

    private static String freshDecor() throws Exception {
        Decor d = new Decor();
        return expectNull(d, "clipShape", "outlineShape", "path", "inner", "side",
                "shadowPath", "shadowHole", "outlineProviderPath", "paint", "gradientMatrix");
    }

    private static String plainRectDraws() throws Exception {
        Decor d = new Decor();
        d.setBounds(0, 0, 80, 60);
        Bitmap bitmap = Bitmap.createBitmap(80, 60, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(bitmap);

        // Empty layout container: neither Paint nor Path allocated.
        d.draw(canvas);
        String err = expectNull(d, "clipShape", "outlineShape", "path", "inner", "side",
                "shadowPath", "shadowHole", "outlineProviderPath", "paint", "gradientMatrix");
        if (err != null) return err;

        // Solid rectangular fill + solid uniform border: still zero Paths allocated.
        d.fill = RED;
        java.util.Arrays.fill(d.borderWidths, 4);
        java.util.Arrays.fill(d.borderColors, BLUE);
        d.draw(canvas);
        err = expectNull(d, "clipShape", "outlineShape", "path", "inner", "side",
                "shadowPath", "shadowHole", "outlineProviderPath", "gradientMatrix");
        if (err != null) return err;
        if (bitmap.getPixel(40, 30) != RED) return "interior was not filled red";
        if (bitmap.getPixel(1, 30) != BLUE) return "border was not stroked blue";
        return null;
    }

    private static String roundedFill() throws Exception {
        Decor d = new Decor();
        d.fill = RED;
        java.util.Arrays.fill(d.radii, 20);
        d.setBounds(0, 0, 80, 80);
        Bitmap bitmap = Bitmap.createBitmap(80, 80, Bitmap.Config.ARGB_8888);
        d.draw(new Canvas(bitmap));
        if (field(d, "path") == null) return "path was not allocated for rounded fill";
        String err = expectNull(d, "clipShape", "outlineShape", "inner", "side",
                "shadowPath", "shadowHole", "outlineProviderPath");
        if (err != null) return err;
        if (bitmap.getPixel(40, 40) != RED) return "rounded center not filled";
        if (Color.alpha(bitmap.getPixel(1, 1)) > 24) return "outer corner not clipped";
        return null;
    }

    private static String singleColorSideBorder() throws Exception {
        Decor d = new Decor();
        d.borderWidths[2] = 4;
        d.borderColors[2] = BLUE;
        d.setBounds(0, 0, 80, 40);
        Bitmap bitmap = Bitmap.createBitmap(80, 40, Bitmap.Config.ARGB_8888);
        d.drawBorders(new Canvas(bitmap));
        if (field(d, "side") != null) return "side Path allocated for single-color border";
        if (bitmap.getPixel(40, 38) != BLUE) return "bottom border missing";
        if (Color.alpha(bitmap.getPixel(40, 10)) > 24) return "interior unexpectedly painted";
        return null;
    }

    private static String insetShadowReuse() throws Exception {
        Decor d = new Decor();
        d.boxShadows = new float[] {2, 2, 6, 0, 1};
        d.boxShadowColors = new int[] {0x80000000};
        d.setBounds(0, 0, 80, 80);
        Bitmap bitmap = Bitmap.createBitmap(80, 80, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(bitmap);
        d.draw(canvas);
        Object firstShadow = field(d, "shadowPath");
        Object firstHole = field(d, "shadowHole");
        if (firstShadow == null || firstHole == null) return "shadowPath or shadowHole not allocated";
        d.draw(canvas);
        if (field(d, "shadowPath") != firstShadow) return "shadowPath was not reused";
        if (field(d, "shadowHole") != firstHole) return "shadowHole was not reused";
        return null;
    }

    private static String clipShapeReuse() throws Exception {
        Decor d = new Decor();
        d.clipPath = new float[] {4, 4, 4, 4, 0, 0, 0, 0, 8, 8, 8, 8};
        Path first = d.clipShape(100, 100);
        Path second = d.clipShape(120, 80);
        if (first == null || first != second) return "clipShape was not reused";
        return null;
    }

    /**
     * A box with a square hole, both squares clockwise: `evenodd` leaves the hole out of what is drawn and pressed,
     * `nonzero` does not.
     */
    private String clipPolygon() {
        Decor d = new Decor();
        View view = new View(getTargetContext());
        view.layout(0, 0, 100, 60);
        d.clipPath = new float[] {
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 20, 20, -20, 20, -20, -20, 20, -20, 20, 20,
            0, 0, 1, 0, 1, 1, 0, 1, 0, 0, 0, 0, 1, 0, 1, 1, 0, 1, 0, 0,
        };
        for (int kind = 2; kind <= 3; kind++) {
            d.clipKind = kind;
            boolean hole = kind == 3;
            Bitmap bitmap = Bitmap.createBitmap(100, 60, Bitmap.Config.ARGB_8888);
            Canvas canvas = new Canvas(bitmap);
            canvas.clipPath(d.clipShape(100, 60));
            canvas.drawColor(RED);
            if (bitmap.getPixel(5, 30) != RED) return "kind " + kind + " does not draw its edge";
            if ((bitmap.getPixel(50, 30) != RED) != hole) return "kind " + kind + " draws the wrong middle";
            if (d.clipsOut(view, 5, 30)) return "kind " + kind + " refuses a press on its edge";
            if (d.clipsOut(view, 50, 30) != hole) return "kind " + kind + " is wrong about a press in the middle";
            if (!d.clipsOut(view, 101, 30)) return "kind " + kind + " takes a press outside";
        }
        return null;
    }

    private String outlineProviderReuse() throws Exception {
        Decor d = new Decor();
        View view = new View(getTargetContext());
        view.layout(0, 0, 100, 60);
        d.clip(view, true);
        ViewOutlineProvider provider = view.getOutlineProvider();
        Outline outline = new Outline();
        provider.getOutline(view, outline);
        if (field(d, "outlineProviderPath") != null) return "outlineProviderPath allocated for plain rect";

        d.radii[0] = 16;
        d.radii[1] = 8;
        provider.getOutline(view, outline);
        Object first = field(d, "outlineProviderPath");
        if (first == null) return "outlineProviderPath not allocated for non-uniform radii";
        provider.getOutline(view, outline);
        if (field(d, "outlineProviderPath") != first) return "outlineProviderPath was not reused";
        return null;
    }
}
