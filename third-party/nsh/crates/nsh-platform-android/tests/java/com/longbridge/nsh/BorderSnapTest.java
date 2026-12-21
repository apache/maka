package com.longbridge.nsh;

import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Color;

/**
 * Border widths snapped to whole device pixels ({@link Decor#snapWidth}), as browsers paint them: a 1 dp border at
 * density 2.625 or 2.8125 is two full rows, not two rows and a partly covered third (#6062).
 *
 * <p>Runs on a device or emulator as an instrumentation, built and run as {@link BorderCornersTest} describes (with
 * this class and {@code com.longbridge.nsh.bordersnaptest} as the package). It prints a {@code PASS} or {@code FAIL}
 * line for each check, and {@code ok} when all pass.
 */
public final class BorderSnapTest extends android.app.Instrumentation {
    private final StringBuilder report = new StringBuilder();

    @Override
    public void onCreate(android.os.Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override
    public void onStart() {
        super.onStart();
        report.append("API ").append(android.os.Build.VERSION.SDK_INT).append('\n');
        int failed = 0;
        failed += check("widths snap down to whole pixels, at least one", widths());
        failed += check("1 dp at 2.625 draws two full rows and nothing below", rows(1 * 2.625f, 2));
        failed += check("1 dp at 2.8125 draws two full rows and nothing below", rows(1 * 2.8125f, 2));
        failed += check("0.5 dp at 2.625 draws one full row", rows(0.5f * 2.625f, 1));
        failed += check("2 / 2.625 dp at 2.625 stays two rows", rows(2 / 2.625f * 2.625f, 2));
        report.append(failed == 0 ? "ok" : failed + " failed").append('\n');
        android.os.Bundle result = new android.os.Bundle();
        result.putString(android.app.Instrumentation.REPORT_KEY_STREAMRESULT, report.toString());
        finish(failed == 0 ? android.app.Activity.RESULT_OK : android.app.Activity.RESULT_CANCELED, result);
    }

    private int check(String what, String problem) {
        report.append(problem == null ? "PASS " : "FAIL ").append(what).append(problem == null ? "" : ": " + problem)
                .append('\n');
        return problem == null ? 0 : 1;
    }

    private static String widths() {
        float[][] cases = {{0, 0}, {-1, 0}, {0.3f, 1}, {1, 1}, {2.625f, 2}, {2.8125f, 2}, {3, 3}, {1.6f * 2.625f, 4},
                {2 / 2.625f * 2.625f, 2}, {2 / 2.8125f * 2.8125f, 2}};
        for (float[] c : cases) {
            float got = Decor.snapWidth(c[0]);
            if (got != c[1]) return c[0] + " px snaps to " + got + ", expected " + c[1];
        }
        return null;
    }

    /** A white uniform border of `px` (snapped) on a 60 x 60 box: rows 0..n-1 full, row n clear. */
    private static String rows(float px, int n) {
        Decor d = new Decor();
        float w = Decor.snapWidth(px);
        for (int i = 0; i < 4; i++) {
            d.borderWidths[i] = w;
            d.borderColors[i] = Color.WHITE;
        }
        d.setBounds(0, 0, 60, 60);
        Bitmap b = Bitmap.createBitmap(60, 60, Bitmap.Config.ARGB_8888);
        d.drawBorders(new Canvas(b));
        for (int y = 0; y < n; y++) {
            int a = Color.alpha(b.getPixel(30, y));
            if (a < 250) return "row " + y + " alpha " + a + ", expected full";
        }
        int a = Color.alpha(b.getPixel(30, n));
        return a == 0 ? null : "row " + n + " alpha " + a + ", expected clear";
    }
}
