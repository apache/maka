package com.longbridge.nsh;

/**
 * Where the dashes of a dashed line go ({@link TextLayouts.Decoration#dashGap}): whole dashes at both ends, as
 * {@code nsh_core::DecorationDashes} lays them out on every backend. Plain JDK, as the other tests here.
 */
public final class DecorationDashesTest {
    public static void main(String[] args) {
        // Chrome's dashed underlines 2 px thick at one device pixel a px, measured on its screenshots: the gaps of
        // 32 to 87 px of text (`nsh_core`'s test has their dash counts).
        float[][] chrome = {
            {32, 8 / 3f}, {36, 4}, {64, 22 / 6f}, {72, 24 / 7f}, {74, 26 / 7f}, {87, 33 / 8f},
        };
        for (float[] c : chrome) {
            float gap = TextLayouts.Decoration.dashGap(c[0], 2);
            check(c[0] + " px: gap " + gap, Math.abs(gap - c[1]) < 1e-4f);
        }
        // Any length: a whole number of dashes and gaps fills it, the gaps nearest two thicknesses.
        for (float t : new float[] {1, 1.5f, 2, 3}) {
            float dash = 3 * t;
            for (float length = 2 * dash + 0.25f; length < 300; length += 0.25f) {
                float gap = TextLayouts.Decoration.dashGap(length, t);
                check(t + " " + length + ": a gap", gap > 0);
                float n = (length + gap) / (dash + gap);
                check(t + " " + length + ": whole dashes, " + n, Math.abs(n - Math.round(n)) < 1e-3f && n >= 2);
                for (int other : new int[] {Math.round(n) - 1, Math.round(n) + 1}) {
                    if (other < 2) continue;
                    float g = (length - other * dash) / (other - 1);
                    if (g > 0) check(t + " " + length + ": nearest gap", Math.abs(gap - 2 * t) <= Math.abs(g - 2 * t) + 1e-4f);
                }
            }
        }
        // Too short for two dashes: drawn whole.
        check("short", TextLayouts.Decoration.dashGap(12, 2) == 0);
        check("no thickness", TextLayouts.Decoration.dashGap(30, 0) == 0);
        check("NaN", TextLayouts.Decoration.dashGap(Float.NaN, 2) == 0);
        System.out.println("DecorationDashesTest: ok");
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }
}
