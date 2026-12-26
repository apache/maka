package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.Rect;
import android.graphics.Typeface;
import android.os.Bundle;
import android.os.ParcelFileDescriptor;
import android.os.SystemClock;
import android.text.Spanned;
import android.text.TextPaint;
import android.text.style.MetricAffectingSpan;
import android.view.View;
import android.view.ViewGroup;
import android.widget.EditText;
import java.io.File;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.util.Arrays;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.Predicate;
import java.util.function.Supplier;

/**
 * The system's bold text (Android 12+, {@code Configuration.fontWeightAdjustment}) makes an app's texts, inputs and
 * canvases heavier by as much as a {@code TextView}'s, in an app that runs as it goes on and in one that starts with it
 * on, and they are as they were once it is off. An input, a {@code TextView} itself, is not made heavier twice.
 */
public final class BoldTextRegression extends Instrumentation {
    private static final String SETTING = "font_weight_adjustment";
    private static final int BOLD = 300;

    private HostActivity host;
    private byte[] font;

    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        String before = "0";
        try {
            before = shell("settings get secure " + SETTING);
            adjust("0");
            File bundle = new File(getTargetContext().getFilesDir(), "bundle.js");
            try (InputStream asset = getTargetContext().getAssets().open("bundle.js")) {
                Files.copy(asset, bundle.toPath(), StandardCopyOption.REPLACE_EXISTING);
            }
            try (InputStream asset = getTargetContext().getAssets().open("font.ttf")) {
                font = asset.readAllBytes();
            }
            Intent intent = new Intent(getTargetContext(), HostActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            host = (HostActivity) startActivitySync(intent);

            show(bundle);
            weights("as the app starts", 400, 900);
            int[] regular = drawn();

            adjust(String.valueOf(BOLD));
            weights("once bold text is on", 700, 1000);
            int[] bold = drawn();
            for (int i = 0; i < bold.length; i++) {
                require(bold[i] > regular[i] * 1.1, "not drawn heavier: " + Arrays.toString(regular) + " to " + Arrays.toString(bold));
            }

            show(bundle);
            weights("in an app that starts with bold text on", 700, 1000);
            require(Arrays.equals(drawn(), bold), "an app that starts with bold text on draws " + Arrays.toString(drawn())
                    + ", one that ran as it went on " + Arrays.toString(bold));

            adjust("0");
            weights("once bold text is off", 400, 900);
            require(Arrays.equals(drawn(), regular), "bold text off draws " + Arrays.toString(drawn()) + ", before it was on "
                    + Arrays.toString(regular));
            result.putString("stream", "BoldTextRegression: PASS (texts, input, canvas) " + Arrays.toString(regular) + " to "
                    + Arrays.toString(bold) + "\n");
        } catch (Throwable error) {
            result.putString("stream", "BoldTextRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            try {
                shell("null".equals(before) ? "settings delete secure " + SETTING : "settings put secure " + SETTING + " " + before);
            } catch (Exception error) {
                result.putString("stream", result.getString("stream") + "the setting was not put back: " + error + "\n");
            }
            if (host != null) runOnMainSync(host::finish);
        }
        finish(status, result);
    }

    /** Runs the app in a view of its own, in place of the one before. */
    private void show(File bundle) throws Exception {
        AtomicReference<String> failure = new AtomicReference<>();
        runOnMainSync(() -> {
            if (host.app != null) host.app.destroy();
            host.app = new NshView(host);
            host.app.setErrorListener(failure::set);
            host.app.registerFont(font);
            host.setContentView(host.app);
            host.app.loadBundleFile(bundle);
        });
        await("the app did not show, error: " + failure.get(), () -> text("Total assets") != null && field("Brand 123") != null);
    }

    /** Waits for the weights each kind of text is laid out in. */
    private void weights(String when, int regular, int heaviest) throws Exception {
        AtomicReference<String> read = new AtomicReference<>();
        String expected = regular + " " + regular + " " + heaviest + " " + regular;
        try {
            await("", () -> {
                read.set(weight("Total assets") + " " + weight("1234567890") + " " + weight("Heaviest") + " "
                        + field("A field").getPaint().getTypeface().getWeight());
                return expected.equals(read.get());
            });
        } catch (AssertionError error) {
            throw new AssertionError("weights " + when + ": " + read.get() + ", expected " + expected);
        }
        // An input in a registered font is drawn with the glyphs a text is, not with lighter ones thickened.
        float[] widths = new float[2];
        runOnMainSync(() -> {
            widths[0] = paint("Brand 123").measureText("Brand 123");
            widths[1] = field("Brand 123").getPaint().measureText("Brand 123");
        });
        require(Math.abs(widths[0] - widths[1]) < 1, "a registered font " + when + ": a text " + widths[0] + " wide, an input " + widths[1]);
    }

    private EditText field(String value) {
        return (EditText) find(host.app, v -> v instanceof EditText && value.contentEquals(((EditText) v).getText()));
    }

    /** The weight the text {@code shown} is laid out in, 0 without it. */
    private int weight(String shown) {
        return text(shown) == null ? 0 : paint(shown).getTypeface().getWeight();
    }

    /** What the text {@code shown} is laid out with. */
    private TextPaint paint(String shown) {
        TextBox box = text(shown);
        Spanned text = (Spanned) box.layout().getText();
        TextPaint paint = new TextPaint();
        paint.setTypeface(Typeface.DEFAULT);
        for (MetricAffectingSpan span : text.getSpans(0, 1, MetricAffectingSpan.class)) span.updateMeasureState(paint);
        return paint;
    }

    /**
     * How much ink the screen shows of the texts of one width, of the canvas and of the first text, once it stands
     * still: the system fades from the screen before a change of its configuration to the one after.
     */
    private int[] drawn() throws Exception {
        waitForIdleSync();
        int[] last = null;
        for (int same = 0, i = 0; i < 50; i++) {
            Bitmap screen = getUiAutomation().takeScreenshot().copy(Bitmap.Config.ARGB_8888, false);
            int[] now = {
                ink(screen, () -> text("1234567890")), ink(screen, () -> find(host.app, v -> v instanceof CanvasBox)),
                ink(screen, () -> text("Total assets")),
            };
            same = Arrays.equals(now, last) ? same + 1 : 0;
            if (same == 5) return now;
            last = now;
            Thread.sleep(100);
        }
        throw new AssertionError("the screen never stood still");
    }

    /** How much ink {@code screen} shows of a view, in black pixels. */
    private int ink(Bitmap screen, Supplier<View> of) {
        Rect r = new Rect();
        runOnMainSync(() -> of.get().getGlobalVisibleRect(r));
        int[] pixels = new int[r.width() * r.height()];
        screen.getPixels(pixels, 0, r.width(), r.left, r.top, r.width(), r.height());
        int dark = 0;
        for (int pixel : pixels) dark += 255 - (pixel & 0xff);
        return dark / 255;
    }

    private TextBox text(String shown) {
        return (TextBox) find(host.app, v -> v instanceof TextBox && ((TextBox) v).layout() != null
                && shown.contentEquals(((TextBox) v).layout().getText()));
    }

    private static View find(View view, Predicate<View> wanted) {
        if (wanted.test(view)) return view;
        if (!(view instanceof ViewGroup)) return null;
        ViewGroup group = (ViewGroup) view;
        for (int i = 0; i < group.getChildCount(); i++) {
            View found = find(group.getChildAt(i), wanted);
            if (found != null) return found;
        }
        return null;
    }

    private void adjust(String weight) throws Exception {
        shell("settings put secure " + SETTING + " " + weight);
    }

    private String shell(String command) throws Exception {
        try (InputStream out = new ParcelFileDescriptor.AutoCloseInputStream(getUiAutomation().executeShellCommand(command))) {
            return new String(out.readAllBytes(), "UTF-8").trim();
        }
    }

    private void await(String message, Supplier<Boolean> condition) throws Exception {
        long deadline = SystemClock.uptimeMillis() + 5000;
        AtomicReference<Boolean> done = new AtomicReference<>(false);
        do {
            runOnMainSync(() -> done.set(condition.get()));
            if (done.get()) return;
            Thread.sleep(50);
        } while (SystemClock.uptimeMillis() < deadline);
        throw new AssertionError(message);
    }

    private static void require(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    /** Handles the setting's change itself, as a packaged app's activity does. */
    public static final class HostActivity extends Activity {
        NshView app;

        @Override protected void onDestroy() {
            if (app != null) app.destroy();
            super.onDestroy();
        }
    }
}
