package com.longbridge.nsh;

/**
 * Where a solid underline breaks for the glyphs' ink ({@link TextLayouts.Decoration#skipInk}), as browsers draw
 * {@code text-decoration-skip-ink: auto}. Plain JDK, as the other tests here.
 */
public final class SkipInkTest {
    public static void main(String[] args) {
        same("no ink: whole", skip(0, 100, new float[0], 2, 1), 0, 100);
        same("too short to draw", skip(0, 0.5f, new float[0], 2, 1));
        // `gypsy`: ink of the descenders at 10-20 and 50-58, widened by 2.
        same("broken around each crossing", skip(0, 100, new float[] {10, 20, 50, 58}, 2, 1), 0, 8, 22, 48, 60, 100);
        same("crossings in any order", skip(0, 100, new float[] {50, 58, 10, 20}, 2, 1), 0, 8, 22, 48, 60, 100);
        same("overlapping crossings merge", skip(0, 100, new float[] {10, 30, 20, 25, 31, 40}, 2, 1), 0, 8, 42, 100);
        same("pieces under the minimum dropped", skip(0, 100, new float[] {10, 20, 24.5f, 30}, 2, 1), 0, 8, 32, 100);
        same("ink past the ends", skip(0, 100, new float[] {-5, 3, 97, 110}, 2, 1), 5, 95);
        same("ink over all of it", skip(0, 100, new float[] {-5, 110}, 2, 1));
        same("negative x", skip(-50, 50, new float[] {-30, -20, 10, 20}, 2, 1), -50, -32, -18, 8, 22, 50);
        // Only the first `count` values count.
        same("count", TextLayouts.Decoration.skipInk(0, 100, new float[] {10, 20, 50, 58}, 2, 2, 1), 0, 8, 22, 100);
        System.out.println("SkipInkTest: ok");
    }

    private static float[] skip(float x1, float x2, float[] crossings, float pad, float min) {
        return TextLayouts.Decoration.skipInk(x1, x2, crossings, crossings.length, pad, min);
    }

    private static void same(String what, float[] got, float... want) {
        boolean ok = got.length == want.length;
        for (int i = 0; ok && i < want.length; i++) ok = Math.abs(got[i] - want[i]) < 1e-4f;
        if (!ok) throw new AssertionError(what + ": " + java.util.Arrays.toString(got));
    }
}
