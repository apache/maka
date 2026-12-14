package com.longbridge.nsh;

import android.graphics.Typeface;
import android.widget.EditText;

/**
 * A registered variable font draws Text and Input at the requested weight, not its default instance (Android 12
 * failed). Built and run as {@link SelectionGeometryTest} (package {@code com.longbridge.nsh.weighttest}).
 */
public final class VariableWeightTest extends android.app.Instrumentation {
    /** {@code nsh-platform-web/tests/fonts/AdwaitaSans-Var-Subset.ttf}: an "H", {@code wght} 100 to 900. */
    private static final String FAMILY = "Adwaita Sans";

    private static final String FONT = "AAEAAAAPAIAAAwBwSFZBUtDmlDgAAAa4AAAAhU1WQVLbYRriAAAHQAAAAKhPUy8ycHZysgAAAbgAAABgYXZhcoAGdcsAAAigAAAA"
            + "NGNtYXAADACbAAACGAAAADRmdmFyARrubwAAB+gAAAC2Z2x5ZoIL+6gAAAD8AAAALmd2YXJV9oWIAAAI1AAAAKBoZWFkNPkK8QAA"
            + "AVQAAAA2aGhlYRaEEvAAAAGUAAAAJGhtdHgLMgH8AAABjAAAAAhsb2NhABcAAAAAAUwAAAAGbWF4cAAdAPYAAAEsAAAAIG5hbWWK"
            + "KqxpAAACTAAABEpwb3N0/qcAjAAABpgAAAAgAAEAtAAABT4F0gALAAAzETMRIREzESMRIRG0vgMOvr788gXS/XwChPouAqb9WgAA"
            + "AAEAAAACAIQADABwAAcAAQAAAAAAAAAAAAAAAAAHAAEAAAAAABcAAAABAAAABABCNT4WVF8PPPUAAwgAAAAAAONdlDIAAAAA48Ar"
            + "PPoX/WwUqgjdAAAAAwACAAAAAAAABUABSAXyALQAAQAAB8D+EgAAFXT6F/doFKoIAAAAAAAAAAAAAAAAAAAAAAIABAUfAZAABQAA"
            + "BTMEzQAAAJoFMwTNAAACzQCMAp8AAAIABQMAAAACAAQAAAABAAAAAAAAAAAAAAAAUlNNUwDAAEgASAfA/hIAAAfAAe4AAAABAAAA"
            + "AAReBdIAAAAgAAwAAAACAAAAAwAAABQAAwABAAAAFAAEACAAAAAEAAQAAQAAAEj//wAAAEj///+5AAEAAAAAAAAAFwEaAAMAAQQJ"
            + "AAEAGAAAAAMAAQQJAAIADgAYAAMAAQQJAA0BIAAmAAMAAQQJAQAAGAFGAAMAAQQJAQEADAFeAAMAAQQJAQIACAFqAAMAAQQJAQMA"
            + "JAFyAAMAAQQJAQQAFAGWAAMAAQQJAQUAMAGqAAMAAQQJAQYACgHaAAMAAQQJAQcAJgHkAAMAAQQJAQgADgAYAAMAAQQJAQkAGgIK"
            + "AAMAAQQJAQoADAIkAAMAAQQJAQsAKAIwAAMAAQQJAQwAEAJYAAMAAQQJAQ0ALAJoAAMAAQQJAQ4ACAKUAAMAAQQJAQ8AJAKcAAMA"
            + "AQQJARAAEgLAAAMAAQQJAREALgLSAAMAAQQJARIACgMAAAMAAQQJARMAJgMKAEEAZAB3AGEAaQB0AGEAIABTAGEAbgBzAFIAZQBn"
            + "AHUAbABhAHIAVABoAGkAcwAgAEYAbwBuAHQAIABTAG8AZgB0AHcAYQByAGUAIABpAHMAIABsAGkAYwBlAG4AcwBlAGQAIAB1AG4A"
            + "ZABlAHIAIAB0AGgAZQAgAFMASQBMACAATwBwAGUAbgAgAEYAbwBuAHQAIABMAGkAYwBlAG4AcwBlACwAIABWAGUAcgBzAGkAbwBu"
            + "ACAAMQAuADEALgAgAFQAaABpAHMAIABsAGkAYwBlAG4AcwBlACAAaQBzACAAYQB2AGEAaQBsAGEAYgBsAGUAIAB3AGkAdABoACAA"
            + "YQAgAEYAQQBRACAAYQB0ADoAIABoAHQAdABwADoALwAvAHMAYwByAGkAcAB0AHMALgBzAGkAbAAuAG8AcgBnAC8ATwBGAEwATwBw"
            + "AHQAaQBjAGEAbAAgAHMAaQB6AGUAVwBlAGkAZwBoAHQAVABoAGkAbgBJAG4AdABlAHIAVgBhAHIAaQBhAGIAbABlAC0AVABoAGkA"
            + "bgBFAHgAdAByAGEATABpAGcAaAB0AEkAbgB0AGUAcgBWAGEAcgBpAGEAYgBsAGUALQBFAHgAdAByAGEATABpAGcAaAB0AEwAaQBn"
            + "AGgAdABJAG4AdABlAHIAVgBhAHIAaQBhAGIAbABlAC0ATABpAGcAaAB0AEkAbgB0AGUAcgBWAGEAcgBpAGEAYgBsAGUATQBlAGQA"
            + "aQB1AG0ASQBuAHQAZQByAFYAYQByAGkAYQBiAGwAZQAtAE0AZQBkAGkAdQBtAFMAZQBtAGkAQgBvAGwAZABJAG4AdABlAHIAVgBh"
            + "AHIAaQBhAGIAbABlAC0AUwBlAG0AaQBCAG8AbABkAEIAbwBsAGQASQBuAHQAZQByAFYAYQByAGkAYQBiAGwAZQAtAEIAbwBsAGQA"
            + "RQB4AHQAcgBhAEIAbwBsAGQASQBuAHQAZQByAFYAYQByAGkAYQBiAGwAZQAtAEUAeAB0AHIAYQBCAG8AbABkAEIAbABhAGMAawBJ"
            + "AG4AdABlAHIAVgBhAHIAaQBhAGIAbABlAC0AQgBsAGEAYwBrAAAAAwAAAAAAAP6kAIwAAAAAAAAAAAAAAAAAAAAAAAAAAAABAAAA"
            + "AAAUAAAAfwAAAAAAAAAAAAEAAAAQAAIAAABQAAAAVgACAAUAAEAAQAAAAAAAAAAAAAAAAADAAMAAAAAAAAAAAAAAAEAAQAAAAEAA"
            + "QADAAMAAAAAAAEAAQAAAAEAAQAAAAQAAAAAAAQAAAAUAAAABAAIAAwAEuO4OyBgAAAACAAIAAAAAAQAAAAAACAAFADRzdHJvAAAA"
            + "AXN0cnMAAAACdW5kbwAAAAN1bmRzAAAAAnhoZ3QAAAAAAAEAAAAMAAEAAABMAAIABQAAQABAAAAAAAAAAAAAAAAAAMAAwAAAAAAA"
            + "AAAAAAAAQABAAAAAQABAAMAAwAAAAAAAQABAAAAAQABAAAAEAAEABQAAAAEAAgADAAT/wgAAAAD/2wAAAAAAAKJcABwAjNEuokoA"
            + "AQAAABAAAgACABQACQAOb3BzegAOAAAADgAAACAAAAAAAQB3Z2h0AGQAAAGQAAADhAAAAAABAQECAAAADgAAAGQAAAEDAQQAAAAO"
            + "AAAAyAAAAQUBBgAAAA4AAAEsAAABBwEIAAAADgAAAZAAAAEJAQoAAAAOAAAB9AAAAQsBDAAAAA4AAAJYAAABDQEOAAAADgAAArwA"
            + "AAEPARAAAAAOAAADIAAAAREBEgAAAA4AAAOEAAABEwAAAAEAAAAAAAIAA8AAwAAAAAAAQABAAAAHwADAAAAAAAAMzQuFGZoXCiZm"
            + "Io8zMzCkQABAAAABAAAAAgAAAAAAGgACAAAAAAAaAAAAAABDgAUALAAPgABAAAAAAA+AAAAAwAAAFYAAAABAAAAPgABAAMAAAA+A"
            + "AEAAQAAHBgECAgICAgIG4Nbi2OLWuIAA/YEABYEGNKRKukqk7oAAwoEAPIEArEAAggKMYoxBAIIADoAAToEAsIEG4Ore6N7qyIAA"
            + "A4EA+4EGECbyCPImGIAADIEA6oE=";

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
        TextLayouts.cacheDir = getContext().getCacheDir();
        String error = TextLayouts.registerFont(FAMILY, android.util.Base64.decode(FONT, 0), 100, 900, false);
        int failed = error == null ? 0 : 1;
        if (error != null) report.append("FAIL registering the font: ").append(error).append('\n');
        failed += run("Text draws each weight", () -> weights(FAMILY, this::textInk));
        failed += run("Input draws each weight", () -> weights(FAMILY, this::inputInk));
        failed += run("a fallback chain draws each weight", () -> weights(FAMILY + ", serif", this::textInk));
        report.append(failed == 0 ? "ok" : failed + " failed").append('\n');
        android.os.Bundle result = new android.os.Bundle();
        result.putString(android.app.Instrumentation.REPORT_KEY_STREAMRESULT, report.toString());
        finish(failed == 0 ? android.app.Activity.RESULT_OK : android.app.Activity.RESULT_CANCELED, result);
    }

    private interface Check {
        String run() throws Exception;
    }

    private interface Ink {
        int of(Typeface typeface);
    }

    private int run(String what, Check check) {
        String problem;
        try {
            problem = check.run();
        } catch (Throwable t) {
            problem = t.toString();
        }
        report.append(problem == null ? "PASS " : "FAIL ").append(what).append(problem == null ? "" : ": " + problem).append('\n');
        return problem == null ? 0 : 1;
    }

    /** Null when "H" darkens from 200 to 400 to 500 (all below synthetic bold). */
    private static String weights(String family, Ink ink) {
        int i200 = ink.of(TextLayouts.typeface(family, 200, false));
        int i400 = ink.of(TextLayouts.typeface(family, 400, false));
        int i500 = ink.of(TextLayouts.typeface(family, 500, false));
        return i200 < i400 && i400 < i500 ? null : "ink at 200/400/500: " + i200 + ", " + i400 + ", " + i500;
    }

    private int textInk(Typeface typeface) {
        android.text.TextPaint paint = new android.text.TextPaint();
        paint.setTypeface(typeface);
        return ink(paint);
    }

    /** As {@code InputBox.configure} sets it. */
    private int inputInk(Typeface typeface) {
        int[] ink = new int[1];
        runOnMainSync(() -> {
            EditText edit = new EditText(new android.view.ContextThemeWrapper(getContext(),
                    android.R.style.Theme_Material_Light));
            edit.setInputType(android.text.InputType.TYPE_CLASS_TEXT);
            edit.setTypeface(typeface);
            ink[0] = ink(edit.getPaint());
        });
        return ink[0];
    }

    /** Opaque pixels of "H" at 100 px. */
    private static int ink(android.graphics.Paint paint) {
        android.graphics.Bitmap bitmap = android.graphics.Bitmap.createBitmap(200, 150, android.graphics.Bitmap.Config.ALPHA_8);
        paint.setTextSize(100);
        paint.setAntiAlias(false);
        new android.graphics.Canvas(bitmap).drawText("H", 20, 120, paint);
        int[] pixels = new int[200 * 150];
        bitmap.copy(android.graphics.Bitmap.Config.ARGB_8888, false).getPixels(pixels, 0, 200, 0, 0, 200, 150);
        int count = 0;
        for (int p : pixels) {
            if ((p >>> 24) != 0) count++;
        }
        return count;
    }
}
