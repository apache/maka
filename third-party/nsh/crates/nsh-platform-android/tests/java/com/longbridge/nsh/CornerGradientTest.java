package com.longbridge.nsh;

/**
 * Which way a gradient toward a corner points ({@link Decor.Gradient#cornerAngle}), as {@code nsh_core}'s
 * {@code GradientKind::linear_angle} on every other backend. Plain JDK, as the other tests here.
 */
public final class CornerGradientTest {
    public static void main(String[] args) {
        // `to top right` in a 200 x 100 box, as browsers draw it: only a square makes it 45 degrees.
        check("wide, top right", Math.abs(Decor.Gradient.cornerAngle(true, false, 200, 100) - 26.565f) < 1e-3f);
        for (float[] box : new float[][] {{200, 100}, {100, 200}, {100, 100}}) {
            float w = box[0], h = box[1];
            for (boolean right : new boolean[] {false, true}) {
                for (boolean bottom : new boolean[] {false, true}) {
                    String what = w + " x " + h + (bottom ? " bottom" : " top") + (right ? " right" : " left");
                    double rad = Math.toRadians(Decor.Gradient.cornerAngle(right, bottom, w, h));
                    double dx = Math.sin(rad), dy = -Math.cos(rad);
                    check(what + ": into its quadrant", dx > 0 == right && dy > 0 == bottom);
                    // Perpendicular to the diagonal through the other two corners.
                    double across = dx * w + dy * (right == bottom ? -h : h);
                    check(what + ": perpendicular, " + across, Math.abs(across) < 1e-3);
                }
            }
        }
        System.out.println("CornerGradientTest: ok");
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }
}
