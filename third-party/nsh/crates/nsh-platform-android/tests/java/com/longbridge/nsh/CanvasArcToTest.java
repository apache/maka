package com.longbridge.nsh;

import java.io.PrintWriter;
import java.io.StringWriter;
import java.util.ArrayList;
import java.util.List;
import java.util.spi.ToolProvider;

/**
 * Coverage for {@link CanvasPainter.ArcTo}, Canvas {@code arcTo} geometry: clockwise and counter-clockwise
 * corners place the arc center inside the corner on the angle bisector, tangent points and endpoints match the
 * two rays for right, acute, obtuse and small-scale corners, and degenerate inputs collapse to a line.
 *
 * <pre>
 * javac --release 17 -classpath $ANDROID_HOME/platforms/android-35/android.jar -d target/java-tests \
 *   $(find crates/nsh-platform-android/java crates/nsh-platform-android/tests/java -name '*.java')
 * java -cp target/java-tests com.longbridge.nsh.CanvasArcToTest
 * </pre>
 */
public final class CanvasArcToTest {
    private static final List<String> failures = new ArrayList<>();

    public static void main(String[] args) {
        double[] out = new double[4];

        // Clockwise right angle: (0, 0) -> (10, 0) -> (10, 10), r = 2.
        check("cw right angle", CanvasPainter.ArcTo.solve(0, 0, 10, 0, 10, 10, 2, out));
        near("cw right cx", out[0], 8);
        near("cw right cy", out[1], 2);
        near("cw right start", out[2], -Math.PI / 2);
        near("cw right sweep", out[3], Math.PI / 2);
        verifyArc("cw right", 0, 0, 10, 0, 10, 10, 2, out);

        // Counter-clockwise right angle: (10, 10) -> (10, 0) -> (0, 0), r = 2.
        check("ccw right angle", CanvasPainter.ArcTo.solve(10, 10, 10, 0, 0, 0, 2, out));
        near("ccw right cx", out[0], 8);
        near("ccw right cy", out[1], 2);
        near("ccw right start", out[2], 0);
        near("ccw right sweep", out[3], -Math.PI / 2);
        verifyArc("ccw right", 10, 10, 10, 0, 0, 0, 2, out);

        // Four corners of a rounded rectangle (CW and CCW, matching outlined fields).
        verifyRect("rect cw r=12", 20, 10, 280, 56, 12, true, out);
        verifyRect("rect ccw r=12", 20, 10, 280, 56, 12, false, out);
        verifyRect("rect cw r=4", 0, 0, 120, 40, 4, true, out);

        // Acute (60 deg) and obtuse (120 deg) corners in both turn directions.
        double s3 = Math.sqrt(3);
        check("acute cw", CanvasPainter.ArcTo.solve(10, 0, 0, 0, 5, 5 * s3, 2, out));
        verifyArc("acute cw", 10, 0, 0, 0, 5, 5 * s3, 2, out);
        near("acute cw |sweep|", Math.abs(out[3]), 2 * Math.PI / 3);

        check("acute ccw", CanvasPainter.ArcTo.solve(5, 5 * s3, 0, 0, 10, 0, 2, out));
        verifyArc("acute ccw", 5, 5 * s3, 0, 0, 10, 0, 2, out);
        near("acute ccw |sweep|", Math.abs(out[3]), 2 * Math.PI / 3);

        check("obtuse cw", CanvasPainter.ArcTo.solve(10, 0, 0, 0, -5, 5 * s3, 2, out));
        verifyArc("obtuse cw", 10, 0, 0, 0, -5, 5 * s3, 2, out);
        near("obtuse cw |sweep|", Math.abs(out[3]), Math.PI / 3);

        check("obtuse ccw", CanvasPainter.ArcTo.solve(-5, 5 * s3, 0, 0, 10, 0, 2, out));
        verifyArc("obtuse ccw", -5, 5 * s3, 0, 0, 10, 0, 2, out);
        near("obtuse ccw |sweep|", Math.abs(out[3]), Math.PI / 3);

        // Small-scale corner where unnormalized cross product is below 1e-9.
        check("small scale", CanvasPainter.ArcTo.solve(0, 0, 1e-5, 0, 1e-5, 1e-5, 2e-6, out));
        near("small scale cx", out[0], 8e-6, 1e-11);
        near("small scale cy", out[1], 2e-6, 1e-11);
        near("small scale sweep", out[3], Math.PI / 2);

        // Sharp hairpin (0.1 deg) and nearly straight (179.9 deg) corners stay finite and tangent.
        double rad = Math.toRadians(0.1);
        check("hairpin", CanvasPainter.ArcTo.solve(10, 0, 0, 0, 10 * Math.cos(rad), 10 * Math.sin(rad), 1, out));
        verifyArc("hairpin", 10, 0, 0, 0, 10 * Math.cos(rad), 10 * Math.sin(rad), 1, out);

        double nearStraight = Math.toRadians(179.9);
        check("near straight",
                CanvasPainter.ArcTo.solve(10, 0, 0, 0, 10 * Math.cos(nearStraight), 10 * Math.sin(nearStraight), 1, out));
        verifyArc("near straight",
                10, 0, 0, 0, 10 * Math.cos(nearStraight), 10 * Math.sin(nearStraight), 1, out);

        // Degenerate cases collapse to a straight line to (x1, y1).
        check("zero radius", !CanvasPainter.ArcTo.solve(0, 0, 5, 0, 5, 5, 0, out));
        check("negative radius", !CanvasPainter.ArcTo.solve(0, 0, 5, 0, 5, 5, -2, out));
        check("NaN radius", !CanvasPainter.ArcTo.solve(0, 0, 5, 0, 5, 5, Double.NaN, out));
        check("infinite radius", !CanvasPainter.ArcTo.solve(0, 0, 5, 0, 5, 5, Double.POSITIVE_INFINITY, out));
        check("collinear straight", !CanvasPainter.ArcTo.solve(0, 0, 5, 0, 10, 0, 2, out));
        check("collinear backtrack", !CanvasPainter.ArcTo.solve(0, 0, 5, 0, 0, 0, 2, out));
        check("coincident p0 == p1", !CanvasPainter.ArcTo.solve(5, 0, 5, 0, 5, 5, 2, out));
        check("coincident p1 == p2", !CanvasPainter.ArcTo.solve(0, 0, 5, 0, 5, 0, 2, out));
        check("NaN coordinate", !CanvasPainter.ArcTo.solve(Double.NaN, 0, 5, 0, 5, 5, 2, out));

        // CanvasPainter.arcTo delegates to ArcTo.solve and passes directly to arc without a duplicate lineTo.
        String arcTo = method(bytecode("CanvasPainter"), "arcTo(");
        check("CanvasPainter.arcTo delegates to ArcTo.solve", arcTo.contains("CanvasPainter$ArcTo.solve:"));
        check("CanvasPainter.arcTo delegates to arc", arcTo.contains("Method arc:"));
        int solveAt = arcTo.indexOf("CanvasPainter$ArcTo.solve:");
        int arcAt = arcTo.indexOf("Method arc:", solveAt);
        String afterSolve = solveAt >= 0 && arcAt > solveAt ? arcTo.substring(solveAt, arcAt) : "";
        int firstLineTo = afterSolve.indexOf("Method lineTo:");
        check("only the fallback branch calls lineTo",
                firstLineTo >= 0 && firstLineTo == afterSolve.lastIndexOf("Method lineTo:"));

        if (!failures.isEmpty()) throw new AssertionError(String.join("; ", failures));
        System.out.println("CanvasArcToTest: all passed");
    }

    private static void verifyRect(
            String label, double x, double y, double w, double h, double r, boolean cw, double[] out) {
        double[][] corners = cw
                ? new double[][] {
                    {x + r, y, x + w, y, x + w, y + h, x + w - r, y + r},
                    {x + w, y + r, x + w, y + h, x, y + h, x + w - r, y + h - r},
                    {x + w - r, y + h, x, y + h, x, y, x + r, y + h - r},
                    {x, y + h - r, x, y, x + w, y, x + r, y + r},
                }
                : new double[][] {
                    {x + r, y, x, y, x, y + h, x + r, y + r},
                    {x, y + r, x, y + h, x + w, y + h, x + r, y + h - r},
                    {x + r, y + h, x + w, y + h, x + w, y, x + w - r, y + h - r},
                    {x + w, y + h - r, x + w, y, x, y, x + w - r, y + r},
                };
        double expectedSweep = cw ? Math.PI / 2 : -Math.PI / 2;
        for (int k = 0; k < corners.length; k++) {
            double[] c = corners[k];
            String name = label + " corner " + k;
            check(name + " solves", CanvasPainter.ArcTo.solve(c[0], c[1], c[2], c[3], c[4], c[5], r, out));
            near(name + " cx", out[0], c[6]);
            near(name + " cy", out[1], c[7]);
            near(name + " sweep", out[3], expectedSweep);
            verifyArc(name, c[0], c[1], c[2], c[3], c[4], c[5], r, out);
        }
    }

    /** Verifies tangency, endpoints on both rays, and that the arc center & midpoint lie inside the corner. */
    private static void verifyArc(
            String label, double x0, double y0, double x1, double y1, double x2, double y2, double r, double[] out) {
        double cx = out[0], cy = out[1], a0 = out[2], sweep = out[3];
        double ux = x0 - x1, uy = y0 - y1;
        double lu = Math.hypot(ux, uy);
        ux /= lu; uy /= lu;
        double vx = x2 - x1, vy = y2 - y1;
        double lv = Math.hypot(vx, vy);
        vx /= lv; vy /= lv;

        // Start point lies on ray p1 -> p0 at positive distance, perpendicular to radius.
        double sx = cx + r * Math.cos(a0), sy = cy + r * Math.sin(a0);
        double sProj = (sx - x1) * ux + (sy - y1) * uy;
        double sPerp = Math.abs((sx - x1) * uy - (sy - y1) * ux);
        check(label + " start on positive ray0", sProj > 0);
        near(label + " start on line0", sPerp, 0, 1e-6);
        near(label + " radius0 perpendicular to ray0", (sx - cx) * ux + (sy - cy) * uy, 0, 1e-6);

        // End point lies on ray p1 -> p2 at the same distance, perpendicular to radius.
        double a2 = a0 + sweep;
        double ex = cx + r * Math.cos(a2), ey = cy + r * Math.sin(a2);
        double eProj = (ex - x1) * vx + (ey - y1) * vy;
        double ePerp = Math.abs((ex - x1) * vy - (ey - y1) * vx);
        check(label + " end on positive ray2", eProj > 0);
        near(label + " end on line2", ePerp, 0, 1e-6);
        near(label + " equal tangent lengths", sProj, eProj, 1e-6);
        near(label + " radius2 perpendicular to ray2", (ex - cx) * vx + (ey - cy) * vy, 0, 1e-6);

        // Center and arc midpoint both lie on the positive angle bisector (inside the corner, never outside).
        double bx = ux + vx, by = uy + vy;
        double lb = Math.hypot(bx, by);
        bx /= lb; by /= lb;
        check(label + " center inside corner", (cx - x1) * bx + (cy - y1) * by > 0);
        near(label + " center on bisector", (cx - x1) * by - (cy - y1) * bx, 0, 1e-6);

        double mx = cx + r * Math.cos(a0 + sweep / 2.0), my = cy + r * Math.sin(a0 + sweep / 2.0);
        double mBisector = (mx - x1) * bx + (my - y1) * by;
        double cBisector = (cx - x1) * bx + (cy - y1) * by;
        near(label + " midpoint on bisector", (mx - x1) * by - (my - y1) * bx, 0, 1e-6);
        near(label + " midpoint closer to corner than center", mBisector, cBisector - r, 1e-6);
    }

    private static void check(String what, boolean ok) {
        if (!ok) failures.add(what);
    }

    private static void near(String what, double actual, double expected) {
        near(what, actual, expected, 1e-6);
    }

    private static void near(String what, double actual, double expected, double tol) {
        if (!Double.isFinite(actual) || Math.abs(actual - expected) > tol) {
            failures.add(what + ": " + actual + " != " + expected);
        }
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
