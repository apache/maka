package com.longbridge.nsh;

import android.annotation.SuppressLint;
import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.os.Build;
import java.util.LinkedHashSet;
import java.util.Set;

/**
 * `<canvas>`: replays a drawing (`encode.rs` `canvas`) in {@link #onDraw} with its {@link CanvasPainter}.
 */
@SuppressLint("ViewConstructor")
final class CanvasBox extends Box {
    private final CanvasPainter painter = new CanvasPainter();
    private final Set<String> wanted = new LinkedHashSet<>();

    boolean hasImage(String uri) {
        return painter.images.containsKey(uri);
    }

    void imageReady(String uri, Images.Image image) {
        if (wanted.contains(uri)) {
            painter.putImage(uri, image);
            invalidate();
        }
    }

    void releaseImages() {
        wanted.clear();
        painter.keepImages(wanted);
    }

    CanvasBox(Context context, Mounter mounter, int id) {
        super(context, mounter, id);
        setWillNotDraw(false);
        painter.shadows = CanvasShadows.UI;
    }

    /**
     * Android 8 draws no shadow layers of shapes on a hardware canvas, so there a drawing that sets a shadow is
     * replayed in software into this bitmap, then drawn as a bitmap, unless all its shadows are fills' drawn from
     * blurred masks ({@link CanvasPainter#shadowsFromMasks}), which a hardware canvas draws as bitmaps.
     */
    private Bitmap software;

    /** Sets the drawing; returns the URIs of the images it draws. */
    Set<String> setDrawing(int[] code, Object[] objects) {
        wanted.clear();
        wanted.addAll(painter.setDrawing(code, objects));
        painter.keepImages(wanted);
        // The painter clips the drawing to the box.
        invalidateInside();
        return wanted;
    }

    void setSlot(int slot, float value) {
        if (painter.setSlot(slot, value)) invalidateInside();
    }

    /**
     * Sets animated value {@code slot} without drawing again: the canvas is out of sight ({@code Mounter.held}),
     * where HWUI would still draw a window frame for it. Returns whether the drawing changed, so it is to be
     * drawn ({@link #showHeld}) once it comes into sight.
     */
    boolean holdSlot(int slot, float value) {
        return painter.setSlot(slot, value);
    }

    /** Draws the values {@link #holdSlot} kept out of sight. */
    void showHeld() {
        invalidateInside();
    }

    @Override
    protected void onDraw(Canvas canvas) {
        super.onDraw(canvas);
        if (painter.isEmpty()) return;
        int w = getWidth(), h = getHeight();
        float density = mounter.density;
        boolean shadowLayers = Build.VERSION.SDK_INT >= 28 || !canvas.isHardwareAccelerated();
        if (painter.hasShadow && !shadowLayers && !painter.shadowsFromMasks) {
            if (w <= 0 || h <= 0) return;
            if (software == null || software.getWidth() != w || software.getHeight() != h) {
                software = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888);
            } else {
                software.eraseColor(0);
            }
            painter.paint(new Canvas(software), w, h, density);
            canvas.drawBitmap(software, 0, 0, null);
            return;
        }
        software = null;
        painter.paint(canvas, w, h, density, shadowLayers);
    }

    @Override
    protected void onDetachedFromWindow() {
        super.onDetachedFromWindow();
        software = null;
    }
}
