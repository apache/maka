package com.longbridge.nsh;

import android.annotation.SuppressLint;
import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Path;
import android.graphics.Rect;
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
            prefixStale = true;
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
        prefixStale = true;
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

    private Path selfClipPath;

    private Path selfClipPath() {
        if (selfClipPath == null) selfClipPath = new Path();
        return selfClipPath;
    }

    @Override
    protected void onDraw(Canvas canvas) {
        super.onDraw(canvas);
        if (painter.isEmpty()) return;
        if (outlinePathClip()) {
            // clipToOutline is off while the outline shows and CanvasPainter
            // clips to the rectangle only: clip the drawing to the shape here.
            int save = canvas.save();
            canvas.clipPath(decor.shape(new Rect(0, 0, getWidth(), getHeight()), 0, selfClipPath()));
            drawPicture(canvas);
            canvas.restoreToCount(save);
            return;
        }
        drawPicture(canvas);
    }

    private void drawPicture(Canvas canvas) {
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
        if (Build.VERSION.SDK_INT >= 29 && canvas.isHardwareAccelerated() && painter.splits() && w > 0 && h > 0
                && (!painter.prefixLayered() || (long) w * h <= MAX_LAYERED_PREFIX)) {
            drawSplit(canvas, w, h, density, shadowLayers);
            return;
        }
        painter.paint(canvas, w, h, density, shadowLayers);
    }

    /**
     * The operations before the drawing's first animated value ({@link CanvasPainter#splits}), recorded once: a frame
     * that changes an animated value replays only the rest over it. For composite operations among them the node
     * is a layer of its own, which hwui draws again only when it is recorded again, not on every frame.
     */
    private Object prefix;
    private boolean prefixStale = true;
    /**
     * The most pixels a prefix that is a layer covers (4 MB): the layer stays for as long as the canvas is shown, where
     * a whole replay's layer is the frame's alone.
     */
    private static final long MAX_LAYERED_PREFIX = 1 << 20;
    private int prefixWidth, prefixHeight;
    private float prefixScale;

    @android.annotation.TargetApi(29)
    private void drawSplit(Canvas canvas, int w, int h, float density, boolean shadowLayers) {
        if (prefix == null) prefix = new android.graphics.RenderNode("canvas");
        android.graphics.RenderNode prefix = (android.graphics.RenderNode) this.prefix;
        if (prefixStale || w != prefixWidth || h != prefixHeight || density != prefixScale) {
            prefix.setPosition(0, 0, w, h);
            prefix.setUseCompositingLayer(painter.prefixLayered(), null);
            android.graphics.RecordingCanvas recording = prefix.beginRecording(w, h);
            try {
                painter.paintPrefix(recording, w, h, density, shadowLayers);
            } finally {
                prefix.endRecording();
            }
            prefixStale = false;
            prefixWidth = w;
            prefixHeight = h;
            prefixScale = density;
        }
        canvas.drawRenderNode(prefix);
        painter.paintSuffix(canvas, w, h, density, shadowLayers);
    }

    /** The fonts its text is drawn with changed: draws it again. */
    void fontsChanged() {
        prefixStale = true;
        invalidateInside();
    }

    @Override
    protected void onDetachedFromWindow() {
        super.onDetachedFromWindow();
        software = null;
        if (prefix != null && Build.VERSION.SDK_INT >= 29) {
            ((android.graphics.RenderNode) prefix).discardDisplayList();
            prefixStale = true;
        }
    }
}
