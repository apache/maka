package com.longbridge.nsh;

import android.annotation.TargetApi;
import android.graphics.Bitmap;
import android.graphics.BlendMode;
import android.graphics.BlurMaskFilter;
import android.graphics.Canvas;
import android.graphics.DashPathEffect;
import android.graphics.LinearGradient;
import android.graphics.Matrix;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.PorterDuff;
import android.graphics.PorterDuffXfermode;
import android.graphics.RadialGradient;
import android.graphics.Rect;
import android.graphics.RectF;
import android.graphics.Shader;
import android.graphics.SweepGradient;
import android.graphics.drawable.Drawable;
import android.os.Build;
import java.util.ArrayDeque;
import java.util.HashMap;

/**
 * Replays a canvas drawing (`encode.rs` `canvas`) onto an Android {@link Canvas}: a {@link CanvasBox}'s on screen,
 * an offscreen bitmap's for `OffscreenCanvas` ({@link CanvasRender}). The drawing stays an int array (float bits,
 * animated value slots, string indices) interpreted on every replay, with no objects per operation.
 *
 * As in canvas (and unlike Android), the current path is built in the
 * canvas's space with the transform current when each piece is added and
 * survives fill / stroke; strokes apply the current transform again so
 * line widths and dashes follow it. Arcs become cubic Béziers here, so
 * transforms apply exactly.
 *
 * Fill shadows come from blurred masks cached in {@link CanvasShadows} when
 * the painter has a cache (a {@link CanvasBox}'s): a solid fill, drawn
 * `source-over` or `lighter`. Every other shadow is Skia's shadow layer.
 *
 * One replay at a time: a painter is used on one thread (the UI thread's, or
 * the offscreen render's own painter on a background thread).
 */
final class CanvasPainter {
    private int[] code = new int[0];
    private Object[] objects = new Object[0];
    /** Animated value slots (colors as ARGB bits); unset slots read 0. */
    private float[] slots = new float[0];
    /** Images it draws, by URI, once loaded. */
    final HashMap<String, Images.Image> images = new HashMap<>();
    void putImage(String uri, Images.Image image) {
        Images.Image old = images.put(uri, image.retain());
        if (old != null) old.release();
    }

    void keepImages(java.util.Collection<String> uris) {
        images.entrySet().removeIf(entry -> {
            if (uris.contains(entry.getKey())) return false;
            entry.getValue().release();
            return true;
        });
    }

    /** Composite operations or clearRect: the drawing gets a layer of its own. */
    private boolean needsLayer;
    /** The drawing sets a shadow (see {@link CanvasBox}). */
    boolean hasShadow;
    /**
     * Every shadow the drawing may cast is a solid fill's, drawn `source-over` or `lighter`: drawn from a mask
     * ({@link #maskShadow}), so without Skia's shadow layers, which a hardware canvas ignores on shapes before
     * API 28 ({@link CanvasBox}).
     */
    boolean shadowsFromMasks;
    /** The cache of fill shadows' masks (UI thread); null: Skia's shadow layers, unless they do not draw. */
    CanvasShadows shadows;
    boolean isEmpty() {
        return code.length == 0;
    }

    /** Sets the drawing; returns the URIs of the images it draws. */
    java.util.List<String> setDrawing(int[] code, Object[] objects) {
        this.code = code;
        this.objects = objects;
        split = UNKNOWN;
        java.util.ArrayList<String> uris = new java.util.ArrayList<>();
        needsLayer = false;
        hasShadow = false;
        // Operations whose shadows are Skia's: strokes, text, images, gradient fills, other composites.
        boolean layered = false;
        Reader r = new Reader();
        while (r.i < code.length) {
            int op = code[r.i];
            if (op == 42) uris.add((String) objects[code[r.i + 1]]);
            if (op == 23 || op == 33 && code[r.i + 1] != 0) needsLayer = true;
            if (op == 34 && code[r.i + 1] != 0) hasShadow = true;
            if (op == 19 || op == 22 || op == 40 || op == 41 || op == 42) layered = true;
            if (op == 24 && code[r.i + 1] == 2) layered = true;
            if (op == 33 && code[r.i + 1] != 0 && code[r.i + 1] != 8) layered = true;
            if (!r.skip()) break;
        }
        shadowsFromMasks = !layered;
        if (hasShadow && pathShape == null) {
            pathShape = new CanvasShadows.Shape();
            operandShape = new CanvasShadows.Shape();
            rectShape = new CanvasShadows.Shape();
        }
        return uris;
    }

    /** Sets animated value slot `slot`; false when it already had `value`. */
    boolean setSlot(int slot, float value) {
        if (slot >= slots.length) slots = java.util.Arrays.copyOf(slots, slot + 1);
        if (Float.floatToRawIntBits(slots[slot]) == Float.floatToRawIntBits(value)) return false;
        slots[slot] = value;
        return true;
    }

    private static final int SLOT_MASK = 0xfff00000, SLOT_BITS = 0x7fa00000;

    /** Walks the code without drawing (to find images). */
    private final class Reader {
        int i;

        /** Skips the operation at `i`; false at an unknown one. */
        boolean skip() {
            int op = code[i++];
            switch (op) {
                case 0: case 1: case 7: case 17: return true;
                case 2: case 3: case 8: case 9: i += 2; return true;
                case 4: case 26: case 27: case 28: case 29: case 31: case 32: case 33: case 34: case 35: case 38: case 39:
                    i += 1; return true;
                case 5: case 6: case 11: i += 6; return true;
                case 10: case 15: case 21: case 22: case 23: i += 4; return true;
                case 12: i += 6; return true;
                case 13: i += 5; return true;
                case 14: i += 8; return true;
                case 16: i += 8; return true;
                case 18: case 20: i += 1; return skipPath();
                case 19: return skipPath();
                case 24: case 25: return skipPaint();
                case 30: i += 1 + code[i]; return true;
                case 36: i += 2; return true;
                case 37: i += 5; return true;
                case 43: i += 1; return true;
                case 40: case 41: i += 4; return true;
                case 42: i += 1 + 1 + 4 + 1 + 4; return true;
                default: return false;
            }
        }

        boolean skipPath() {
            int n = code[i++];
            for (int k = 0; k < n; k++) if (!skip()) return false;
            return true;
        }

        boolean skipPaint() {
            i = afterPaint(i);
            return true;
        }
    }

    /** The index after the paint at `at` (its kind word). */
    private int afterPaint(int at) {
        int kind = code[at++];
        if (kind == 0 || kind == 1) return at + 1;
        int shape = code[at++];
        at += shape == 0 ? 4 : shape == 1 ? 6 : 3;
        int stops = code[at++];
        return at + stops * 2;
    }

    // --- Replay ---------------------------------------------------------------

    private static final class State {
        int fillKind, fillColor, fillAt; // kind 0 color, 1 slot, 2 gradient (at: its code offset)
        int strokeKind, strokeColor, strokeAt;
        float lineWidth = 1, miter = 10, dashOffset, alpha = 1;
        int cap, join, composite;
        float[] dash;
        int shadowColor;
        float shadowBlur, shadowX, shadowY;
        float fontSize = 10;
        int fontWeight = 400;
        boolean italic;
        String family;
        /** The font's OpenType feature bits, and `fontVariantNumeric`'s. */
        int variant, numeric;
        int align, baseline;
        /** The transform; whoever changes it says so ({@link #transformed}). */
        final Matrix ctm = new Matrix();
        /** {@link #ctm}'s values, {@link #UNIT} for the identity; null: not read since it changed. */
        private float[] values = UNIT;
        private static final float[] UNIT = {1, 0, 0, 0, 1, 0, 0, 0, 1};

        void transformed() {
            values = null;
        }

        /** {@link #ctm}'s values, not to be changed. */
        float[] values() {
            if (values == null) {
                if (ctm.isIdentity()) values = UNIT;
                else ctm.getValues(values = new float[9]);
            }
            return values;
        }

        boolean identity() {
            return values() == UNIT;
        }

        /**
         * Maps the first {@code n} points by {@link #ctm}, which is affine. Not `Matrix.mapPoints`: a JNI call that
         * copies the array both ways, for one to three points at a time, was a quarter of a replay.
         */
        void map(float[] points, int n) {
            if (identity()) return;
            float[] m = values();
            for (int k = 0; k < 2 * n; k += 2) {
                float x = points[k], y = points[k + 1];
                points[k] = m[Matrix.MSCALE_X] * x + (m[Matrix.MSKEW_X] * y + m[Matrix.MTRANS_X]);
                points[k + 1] = m[Matrix.MSKEW_Y] * x + (m[Matrix.MSCALE_Y] * y + m[Matrix.MTRANS_Y]);
            }
        }

        State copy() {
            State s = new State();
            s.fillKind = fillKind; s.fillColor = fillColor; s.fillAt = fillAt;
            s.strokeKind = strokeKind; s.strokeColor = strokeColor; s.strokeAt = strokeAt;
            s.lineWidth = lineWidth; s.miter = miter; s.dashOffset = dashOffset; s.alpha = alpha;
            s.cap = cap; s.join = join; s.composite = composite; s.dash = dash;
            s.shadowColor = shadowColor; s.shadowBlur = shadowBlur; s.shadowX = shadowX; s.shadowY = shadowY;
            s.fontSize = fontSize; s.fontWeight = fontWeight; s.italic = italic; s.family = family;
            s.variant = variant; s.numeric = numeric;
            s.align = align; s.baseline = baseline;
            s.ctm.set(ctm);
            s.values = values;
            return s;
        }
    }

    private int i;
    private State s;
    private final ArrayDeque<State> stack = new ArrayDeque<>();
    private final Path path = new Path();
    /**
     * Paths a replay reuses instead of allocating one per operation: a recording canvas keeps its own copy of each
     * path it draws (Skia's paths copy on write), so the next operation may rewind them.
     */
    private final Path operand = new Path(), rect = new Path(), strokeLocal = new Path();
    private final Matrix inverse = new Matrix(), identity = new Matrix();
    private final float[] corners = new float[8];
    /** The path being built has a current point: `curX`, `curY` (view space), its subpath starting at `startX`, `startY`. */
    private boolean hasPoint;
    private float curX, curY, startX, startY;
    private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final float[] pts = new float[6];
    private final double[] arcToOut = new double[4];
    /**
     * The elements of `path`, `operand` and `rect` as they are built, for the shadow masks' keys (when the drawing
     * sets a shadow; null until one does).
     */
    private CanvasShadows.Shape pathShape, operandShape, rectShape;
    /** The elements of `path`, `operand` and `rect` as they are built, to find a drawn path unchanged ({@link #stable}). */
    private final PathKey pathKey = new PathKey(), operandKey = new PathKey(), rectKey = new PathKey();
    /** The paths this replay's fills and strokes drew, in order, as the last replay drew them ({@link #stable}). */
    private Drawn[] drawn = new Drawn[0];
    /** How many fills and strokes this replay drew so far. */
    private int draws;
    /** What draws shadow masks, reused: the mask's paint, the blur's, a mask's path and the bounds of a path. */
    private final Paint maskPaint = new Paint(), blurPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Path maskPath = new Path();
    private final Matrix maskMatrix = new Matrix();
    private final RectF maskBounds = new RectF();
    private final Rect maskSource = new Rect(), maskTarget = new Rect();
    /** A mask's slices along x and y: source start and end, target start and end, four per slice. */
    private final int[] slicesX = new int[12], slicesY = new int[12];
    /**
     * What a paint is reset to. Copied rather than `Paint.reset()`, which also looks up the locales and, from Android
     * 15, whether a compatibility change applies to the app. Text resets its paint, as it draws in the current locales.
     */
    private static final Paint BLANK = new Paint();
    private static final PorterDuffXfermode ADD = new PorterDuffXfermode(PorterDuff.Mode.ADD);
    /** This replay's pixels per point, and whether Skia's shadow layers draw on its canvas. */
    private float scale = 1;
    private boolean shadowLayers = true;

    private float num() {
        int raw = code[i++];
        if ((raw & SLOT_MASK) == SLOT_BITS) {
            int slot = raw & 0xfffff;
            animated();
            return slot < slots.length ? slots[slot] : 0;
        }
        return Float.intBitsToFloat(raw);
    }

    private float flt() {
        return Float.intBitsToFloat(code[i++]);
    }

    /** Replays the drawing onto `canvas`, clipped to `width` × `height` pixels, at `scale` pixels per point. */
    void paint(Canvas canvas, int width, int height, float scale) {
        paint(canvas, width, height, scale, true);
    }

    /**
     * {@link #paint(Canvas, int, int, float)}; without `shadowLayers` (a hardware canvas before API 28, which
     * ignores them on shapes) every fill shadow is drawn from a mask, cached or not.
     */
    void paint(Canvas canvas, int width, int height, float scale, boolean shadowLayers) {
        if (code.length == 0) return;
        begin(scale, shadowLayers);
        int base = canvas.save();
        // A canvas draws within its bounds (parents do not clip children).
        canvas.clipRect(0, 0, width, height);
        canvas.scale(scale, scale);
        // Composite operations compose with the drawing only, not what is behind it.
        if (needsLayer) canvas.saveLayer(null, null);
        firstAnimated = -1;
        while (i < code.length) {
            opAt = i;
            if (!op(canvas)) break;
        }
        canvas.restoreToCount(base);
        if (split == UNKNOWN) split = splitAt();
    }

    /** Resets the replay's state to the drawing's start. */
    private void begin(float scale, boolean shadowLayers) {
        this.scale = scale;
        this.shadowLayers = shadowLayers;
        s = new State();
        stack.clear();
        path.rewind();
        path.setFillType(Path.FillType.WINDING);
        pathKey.reset();
        ovalAt = -1;
        if (pathShape != null) pathShape.reset();
        draws = 0;
        hasPoint = false;
        clipped = false;
        i = 0;
    }

    // --- Prefix ---------------------------------------------------------------
    //
    // An animated value changing replays the whole drawing, though the operations before the first that reads one
    // draw the same each time (a sparkline's curve under its pulsing dot). `CanvasBox` records those once into a
    // node of their own ({@link #paintPrefix}) and replays only the rest on each frame ({@link #paintSuffix}). The
    // split is where the first full replay read the first animated value: the code has no branches, so every
    // replay reads its first one there.

    private static final int UNKNOWN = -2;
    /** The operation the suffix starts at; -1: the drawing does not split; {@link #UNKNOWN} until a full replay. */
    private int split = UNKNOWN;
    /** Where the operation being replayed starts, and where a full replay first read an animated value (-1: none). */
    private int opAt, firstAnimated = -1;
    /**
     * Whether the state where the first animated value is read lets the drawing split there: no save open and no clip
     * set outside one (the prefix's node would keep them from the suffix), the composite operation `source-over` and
     * no shadow (whose masks' keys a snapshot would have to keep).
     */
    private boolean splittable;
    /** A clip was set outside any save. */
    private boolean clipped;

    private void animated() {
        if (firstAnimated >= 0) return;
        firstAnimated = opAt;
        splittable = stack.isEmpty() && !clipped && s.composite == 0 && !hasShadow;
    }

    /**
     * Where the drawing splits, after a full replay: where it first read an animated value, when operations come
     * before it and every one from there on draws `source-over` (so drawing the suffix over the prefix, even over its
     * layer for composite operations before the split, draws what one replay would). -1: it does not split.
     */
    private int splitAt() {
        if (firstAnimated <= 0 || !splittable) return -1;
        Reader r = new Reader();
        r.i = firstAnimated;
        while (r.i < code.length) {
            int op = code[r.i];
            if (op == 23 || op == 33 && code[r.i + 1] != 0) return -1;
            if (!r.skip()) return -1;
        }
        return firstAnimated;
    }

    /** Whether the drawing splits into a prefix and a suffix: known once it has been replayed whole ({@link #paint}). */
    boolean splits() {
        return split > 0;
    }

    /** Whether the prefix composites as a layer of its own (composite operations or clearRect in it). */
    boolean prefixLayered() {
        return needsLayer;
    }

    /** The replay's state where the suffix starts, as {@link #paintPrefix} left it. */
    private State splitState;
    private final Path splitPath = new Path();
    private final PathKey splitKey = new PathKey();
    private int splitDraws, splitOvalAt;
    private final RectF splitOvalLocal = new RectF(), splitOvalView = new RectF();
    private final float[] splitOvalMatrix = new float[9];
    private boolean splitOvalInView, splitOvalCcw, splitHasPoint;
    private float splitCurX, splitCurY, splitStartX, splitStartY;

    /**
     * Replays the operations before the split ({@link #splits}) onto {@code canvas}, clipped and scaled as
     * {@link #paint} does, without its layer (the caller's node composites as one when {@link #prefixLayered}),
     * and keeps the state the suffix starts from.
     */
    void paintPrefix(Canvas canvas, int width, int height, float scale, boolean shadowLayers) {
        begin(scale, shadowLayers);
        int base = canvas.save();
        canvas.clipRect(0, 0, width, height);
        canvas.scale(scale, scale);
        while (i < split) {
            opAt = i;
            if (!op(canvas)) break;
        }
        canvas.restoreToCount(base);
        splitState = s.copy();
        splitPath.set(path);
        splitPath.setFillType(path.getFillType());
        splitKey.set(pathKey);
        splitDraws = draws;
        splitOvalAt = ovalAt;
        splitOvalLocal.set(ovalLocal);
        splitOvalView.set(ovalView);
        System.arraycopy(ovalMatrix, 0, splitOvalMatrix, 0, 9);
        splitOvalInView = ovalInView;
        splitOvalCcw = ovalCcw;
        splitHasPoint = hasPoint;
        splitCurX = curX; splitCurY = curY; splitStartX = startX; splitStartY = startY;
    }

    /** Replays the operations from the split on, from the state {@link #paintPrefix} kept, over its node. */
    void paintSuffix(Canvas canvas, int width, int height, float scale, boolean shadowLayers) {
        this.scale = scale;
        this.shadowLayers = shadowLayers;
        s = splitState.copy();
        stack.clear();
        path.set(splitPath);
        path.setFillType(splitPath.getFillType());
        pathKey.set(splitKey);
        draws = splitDraws;
        ovalAt = splitOvalAt;
        ovalLocal.set(splitOvalLocal);
        ovalView.set(splitOvalView);
        System.arraycopy(splitOvalMatrix, 0, ovalMatrix, 0, 9);
        ovalInView = splitOvalInView;
        ovalCcw = splitOvalCcw;
        hasPoint = splitHasPoint;
        curX = splitCurX; curY = splitCurY; startX = splitStartX; startY = splitStartY;
        clipped = false;
        int base = canvas.save();
        canvas.clipRect(0, 0, width, height);
        canvas.scale(scale, scale);
        i = split;
        while (i < code.length) {
            opAt = i;
            if (!op(canvas)) break;
        }
        canvas.restoreToCount(base);
    }

    /** Replays one operation; false at an unknown one. */
    private boolean op(Canvas canvas) {
        int op = code[i++];
        switch (op) {
            case 0: stack.push(s.copy()); canvas.save(); return true;
            case 1:
                if (!stack.isEmpty()) {
                    s = stack.pop();
                    canvas.restore();
                }
                return true;
            case 2: { float x = num(), y = num(); s.ctm.preTranslate(x, y); s.transformed(); return true; }
            case 3: { float x = num(), y = num(); s.ctm.preScale(x, y); s.transformed(); return true; }
            case 4: s.ctm.preRotate((float) Math.toDegrees(num())); s.transformed(); return true;
            case 5: { Matrix m = matrix(); s.ctm.preConcat(m); s.transformed(); return true; }
            case 6: { Matrix m = matrix(); s.ctm.set(m); s.transformed(); return true; }
            case 7:
                path.rewind();
                pathKey.reset();
                ovalAt = -1;
                if (pathShape != null) pathShape.reset();
                hasPoint = false;
                return true;
            case 8: case 9: case 10: case 11: case 12: case 13: case 14: case 15: case 16: case 17:
                i--;
                return pathOp(path);
            case 18: {
                int rule = code[i++];
                Path p = readPath();
                if (p == null) return false;
                p.setFillType(rule == 1 ? Path.FillType.EVEN_ODD : Path.FillType.WINDING);
                fill(canvas, stable(p, false), shapeOf(p));
                return true;
            }
            case 19: {
                Path p = readPath();
                if (p == null) return false;
                stroke(canvas, p);
                return true;
            }
            case 20: {
                int rule = code[i++];
                Path p = readPath();
                if (p == null) return false;
                p.setFillType(rule == 1 ? Path.FillType.EVEN_ODD : Path.FillType.WINDING);
                canvas.clipPath(p);
                if (stack.isEmpty()) clipped = true;
                return true;
            }
            case 21: fill(canvas, stable(rectPath(), false), rectShape); return true;
            case 22: stroke(canvas, rectPath()); return true;
            case 23: {
                Path p = rectPath();
                paint.set(BLANK);
                paint.setXfermode(new PorterDuffXfermode(PorterDuff.Mode.CLEAR));
                canvas.drawPath(p, paint);
                paint.setXfermode(null);
                return true;
            }
            // Paints are read where they are used, with the slot values then.
            case 24: s.fillKind = code[i]; s.fillAt = i + 1; i = afterPaint(i); return true;
            case 25: s.strokeKind = code[i]; s.strokeAt = i + 1; i = afterPaint(i); return true;
            case 26: { float w = num(); if (w > 0 && !Float.isInfinite(w) && !Float.isNaN(w)) s.lineWidth = w; return true; }
            case 27: s.cap = code[i++]; return true;
            case 28: s.join = code[i++]; return true;
            case 29: s.miter = flt(); return true;
            case 30: {
                int n = code[i++];
                float[] d = new float[n];
                for (int k = 0; k < n; k++) d[k] = flt();
                s.dash = n == 0 ? null : d;
                return true;
            }
            case 31: s.dashOffset = num(); return true;
            case 32: { float a = num(); if (a >= 0 && a <= 1) s.alpha = a; return true; }
            case 33: s.composite = code[i++]; return true;
            case 34: s.shadowColor = code[i++]; return true;
            case 35: s.shadowBlur = flt(); return true;
            case 36: s.shadowX = flt(); s.shadowY = flt(); return true;
            case 37: {
                s.fontSize = flt();
                s.fontWeight = code[i++];
                s.italic = code[i++] != 0;
                int family = code[i++];
                s.family = family >= 0 ? (String) objects[family] : null;
                s.variant = code[i++];
                return true;
            }
            case 43: s.numeric = code[i++]; return true;
            case 38: s.align = code[i++]; return true;
            case 39: s.baseline = code[i++]; return true;
            case 40: case 41: {
                String text = (String) objects[code[i++]];
                float x = num(), y = num(), max = flt();
                text(canvas, text, x, y, max, op == 41);
                return true;
            }
            case 42: {
                String uri = (String) objects[code[i++]];
                boolean hasSource = code[i++] != 0;
                float sx = flt(), sy = flt(), sw = flt(), sh = flt();
                float density = flt();
                float dx = num(), dy = num(), dw = num(), dh = num();
                image(canvas, uri, hasSource, sx, sy, sw, sh, density, dx, dy, dw, dh);
                return true;
            }
            default: return false;
        }
    }

    private Matrix matrix() {
        float a = num(), b = num(), c = num(), d = num(), e = num(), f = num();
        Matrix m = new Matrix();
        m.setValues(new float[] {a, c, e, b, d, f, 0, 0, 1});
        return m;
    }

    /** A path operand: -1 is the current path, else a list of operations. */
    private Path readPath() {
        int n = code[i++];
        if (n < 0) return path;
        Path p = operand;
        p.rewind();
        operandKey.reset();
        if (operandShape != null) operandShape.reset();
        // A Path2D has a current point of its own.
        boolean had = hasPoint;
        float cx = curX, cy = curY, sx = startX, sy = startY;
        hasPoint = false;
        boolean ok = true;
        for (int k = 0; k < n && ok; k++) ok = pathOp(p);
        hasPoint = had;
        curX = cx; curY = cy; startX = sx; startY = sy;
        return ok ? p : null;
    }

    /** The rectangle of fillRect / strokeRect / clearRect (not the current path). */
    private Path rectPath() {
        float x = num(), y = num(), w = num(), h = num();
        Path p = rect;
        p.rewind();
        float[] q = corners;
        q[0] = x; q[1] = y; q[2] = x + w; q[3] = y; q[4] = x + w; q[5] = y + h; q[6] = x; q[7] = y + h;
        s.map(q, 4);
        p.moveTo(q[0], q[1]);
        p.lineTo(q[2], q[3]);
        p.lineTo(q[4], q[5]);
        p.lineTo(q[6], q[7]);
        p.close();
        rectKey.reset();
        rectKey.add(q, 8);
        CanvasShadows.Shape shape = rectShape;
        if (shape != null) {
            shape.reset();
            float[] a = pts;
            for (int k = 0; k < 4; k++) {
                a[0] = q[2 * k];
                a[1] = q[2 * k + 1];
                shape.add(k == 0 ? CanvasShadows.MOVE : CanvasShadows.LINE, a, 1);
            }
            shape.add(CanvasShadows.CLOSE, a, 0);
        }
        return p;
    }

    /**
     * The path to draw for {@code p}, the path of this replay's next fill, or stroke ({@code stroked}, drawn in
     * the drawing's own space, under the transform): the path kept from the last replay when it is built of
     * the same elements, so Skia meets the same path again; an oval for one whole circle or ellipse; else {@code p}
     * itself (a stroke's caller then maps it to the drawing's space).
     *
     * A path Skia does not tessellate (a curve's fill, a stroke) it draws from a coverage mask, which it rasterizes
     * on the CPU and uploads; it keeps the mask for a path it has seen ({@code fAllowPathMaskCaching}, keyed by the
     * path's generation). A replay builds its paths anew, each a new generation, so a canvas that replays for an
     * animated value alone (a sparkline's pulse, whose curve stays put) would rasterize and upload all of its
     * curves on every frame.
     */
    private Path stable(Path p, boolean stroked) {
        PathKey key = p == path ? pathKey : p == operand ? operandKey : p == rect ? rectKey : null;
        if (key == null || draws >= MAX_DRAWN) return p;
        int at = draws++;
        if (at >= drawn.length) drawn = java.util.Arrays.copyOf(drawn, Math.min(MAX_DRAWN, Math.max(8, at * 2)));
        Drawn d = drawn[at];
        if (d == null) drawn[at] = d = new Drawn();
        boolean evenOdd = p.getFillType() == Path.FillType.EVEN_ODD;
        float[] ctm = stroked ? s.values() : null;
        boolean same = d.evenOdd == evenOdd && d.stroked == stroked && key.equals(d.key)
                && (!stroked || java.util.Arrays.equals(ctm, d.ctm));
        if (same && d.kept) return d.path;
        if (!same) {
            d.key.set(key);
            d.evenOdd = evenOdd;
            d.stroked = stroked;
            d.ctm = ctm;
        }
        // The current path when it is one whole circle or ellipse (closed or not, which a whole one draws alike):
        // an oval, which Skia draws analytically, without a mask.
        int n = pathKey.length;
        boolean oval = p == path && ovalAt > 0
                && (ovalAt == n || ovalAt == n - 1 && pathKey.values[ovalAt] == CanvasShadows.CLOSE)
                && (stroked ? java.util.Arrays.equals(ctm, ovalMatrix) : ovalInView);
        // A path changed since the last replay is likely animated and changes again: it draws as built (copying it
        // would cost more than it saves), and is kept from the first replay that meets it unchanged.
        d.kept = same || oval;
        if (!d.kept) return p;
        // Reused: what a recording drew keeps its own copy (Skia's paths copy on write).
        if (d.path == null) d.path = new Path();
        else d.path.rewind();
        if (oval) d.path.addOval(stroked ? ovalLocal : ovalView, ovalCcw ? Path.Direction.CCW : Path.Direction.CW);
        else if (stroked && !s.identity()) p.transform(inverse, d.path);
        else d.path.set(p);
        d.path.setFillType(p.getFillType());
        return d.path;
    }

    /**
     * The current path's elements when they are one whole circle or ellipse ({@link #oval}), else -1: the length of
     * {@link #pathKey} then, which grows with any element after it.
     */
    private int ovalAt = -1;
    /** That oval's bounds: in the drawing's space under {@link #ovalMatrix}, and in view space if it stays a rect. */
    private final RectF ovalLocal = new RectF(), ovalView = new RectF();
    private final float[] ovalMatrix = new float[9];
    private boolean ovalInView, ovalCcw;

    /** Whether `p` is the current path, still empty: an arc into it may be all it holds ({@link #oval}). */
    private boolean isAlone(Path p) {
        return p == path && pathKey.length == 0;
    }

    /**
     * Notes the arc just added to the empty current path as an oval when it is whole and unrotated, starting at
     * angle 0 where `Path.addOval` starts too: drawn the same, a path of curves or an oval.
     */
    private void oval(float cx, float cy, float rx, float ry, float rotation, float start, float sweep) {
        if (!(rx > 0 && ry > 0) || rotation != 0 || start != 0 || Math.abs(sweep) != (float) (Math.PI * 2)) return;
        ovalAt = pathKey.length;
        ovalCcw = sweep < 0;
        ovalLocal.set(cx - rx, cy - ry, cx + rx, cy + ry);
        System.arraycopy(s.values(), 0, ovalMatrix, 0, 9);
        ovalInView = s.identity() || s.ctm.rectStaysRect();
        if (s.identity()) ovalView.set(ovalLocal);
        else if (ovalInView) s.ctm.mapRect(ovalView, ovalLocal);
    }

    /** At most this many fills and strokes of a replay keep their paths ({@link #stable}); the rest draw as built. */
    private static final int MAX_DRAWN = 64;

    /** A path a replay drew ({@link #stable}): its elements, its fill rule and, for a stroke, the matrix. */
    private static final class Drawn {
        final PathKey key = new PathKey();
        boolean evenOdd, stroked;
        /** Whether {@link #path} is the path of {@link #key} (else it was drawn as built). */
        boolean kept;
        /** The values of the stroke's matrix ({@link State#values()}). */
        float[] ctm;
        Path path;
    }

    /** A path's elements as built: each verb, then its points (view space). */
    private static final class PathKey {
        float[] values = new float[32];
        int length;

        void reset() {
            length = 0;
        }

        void add(float v) {
            if (length == values.length) values = java.util.Arrays.copyOf(values, length * 2);
            values[length++] = v;
        }

        void add(float[] a, int n) {
            if (length + n > values.length) values = java.util.Arrays.copyOf(values, Math.max(length + n, length * 2));
            System.arraycopy(a, 0, values, length, n);
            length += n;
        }

        void set(PathKey other) {
            length = 0;
            add(other.values, other.length);
        }

        boolean equals(PathKey other) {
            if (length != other.length) return false;
            for (int k = 0; k < length; k++) {
                if (Float.floatToRawIntBits(values[k]) != Float.floatToRawIntBits(other.values[k])) return false;
            }
            return true;
        }
    }

    /** The elements kept of `p` (one of the painter's paths) for shadow masks; null when none are kept. */
    private CanvasShadows.Shape shapeOf(Path p) {
        if (pathShape == null || !hasShadow) return null;
        return p == path ? pathShape : p == operand ? operandShape : p == rect ? rectShape : null;
    }

    /** Keeps the element of `verb` just added to `p`, its `n` points in `pts`. */
    private void keep(Path p, int verb, int n) {
        PathKey key = p == path ? pathKey : p == operand ? operandKey : null;
        if (key != null) {
            key.add(verb);
            key.add(pts, 2 * n);
        }
        CanvasShadows.Shape shape = shapeOf(p);
        if (shape != null) shape.add(verb, pts, n);
    }

    private void moveTo(Path p, float x, float y) {
        pts[0] = x; pts[1] = y;
        s.map(pts, 1);
        p.moveTo(pts[0], pts[1]);
        keep(p, CanvasShadows.MOVE, 1);
        hasPoint = true;
        curX = startX = pts[0];
        curY = startY = pts[1];
    }

    private void lineTo(Path p, float x, float y) {
        if (!hasPoint) {
            moveTo(p, x, y);
            return;
        }
        pts[0] = x; pts[1] = y;
        s.map(pts, 1);
        p.lineTo(pts[0], pts[1]);
        keep(p, CanvasShadows.LINE, 1);
        curX = pts[0];
        curY = pts[1];
    }

    private void cubicTo(Path p, float x1, float y1, float x2, float y2, float x, float y) {
        if (!hasPoint) moveTo(p, x1, y1);
        pts[0] = x1; pts[1] = y1; pts[2] = x2; pts[3] = y2; pts[4] = x; pts[5] = y;
        s.map(pts, 3);
        p.cubicTo(pts[0], pts[1], pts[2], pts[3], pts[4], pts[5]);
        keep(p, CanvasShadows.CUBIC, 3);
        curX = pts[4];
        curY = pts[5];
    }

    private void close(Path p) {
        p.close();
        keep(p, CanvasShadows.CLOSE, 0);
        curX = startX;
        curY = startY;
    }

    /** Appends one path operation (codes 8–17) to `p`. */
    private boolean pathOp(Path p) {
        int op = code[i++];
        switch (op) {
            case 8: { float x = num(), y = num(); moveTo(p, x, y); return true; }
            case 9: { float x = num(), y = num(); lineTo(p, x, y); return true; }
            case 10: {
                float cx = num(), cy = num(), x = num(), y = num();
                if (!hasPoint) moveTo(p, cx, cy);
                pts[0] = cx; pts[1] = cy; pts[2] = x; pts[3] = y;
                s.map(pts, 2);
                p.quadTo(pts[0], pts[1], pts[2], pts[3]);
                keep(p, CanvasShadows.QUAD, 2);
                curX = pts[2];
                curY = pts[3];
                return true;
            }
            case 11: {
                float a = num(), b = num(), c = num(), d = num(), e = num(), f = num();
                cubicTo(p, a, b, c, d, e, f);
                return true;
            }
            case 12: {
                float x = num(), y = num(), r = num(), start = num(), end = num();
                boolean ccw = code[i++] != 0;
                float sw = sweep(start, end, ccw);
                boolean alone = isAlone(p);
                arc(p, x, y, Math.max(0, r), Math.max(0, r), 0, start, sw);
                if (alone) oval(x, y, r, r, 0, start, sw);
                return true;
            }
            case 13: {
                float x1 = num(), y1 = num(), x2 = num(), y2 = num(), r = num();
                arcTo(p, x1, y1, x2, y2, Math.max(0, r));
                return true;
            }
            case 14: {
                float x = num(), y = num(), rx = num(), ry = num(), rot = num(), start = num(), end = num();
                boolean ccw = code[i++] != 0;
                if (rx >= 0 && ry >= 0) {
                    float sw = sweep(start, end, ccw);
                    boolean alone = isAlone(p);
                    arc(p, x, y, rx, ry, rot, start, sw);
                    if (alone) oval(x, y, rx, ry, rot, start, sw);
                }
                return true;
            }
            case 15: {
                float x = num(), y = num(), w = num(), h = num();
                moveTo(p, x, y);
                lineTo(p, x + w, y);
                lineTo(p, x + w, y + h);
                lineTo(p, x, y + h);
                close(p);
                moveTo(p, x, y);
                return true;
            }
            case 16: {
                float x = num(), y = num(), w = num(), h = num();
                float[] r = fitRadii(w, h, new float[] {num(), num(), num(), num()});
                float hp = (float) (Math.PI / 2);
                moveTo(p, x + r[0], y);
                lineTo(p, x + w - r[1], y);
                arc(p, x + w - r[1], y + r[1], r[1], r[1], 0, -hp, hp);
                lineTo(p, x + w, y + h - r[2]);
                arc(p, x + w - r[2], y + h - r[2], r[2], r[2], 0, 0, hp);
                lineTo(p, x + r[3], y + h);
                arc(p, x + r[3], y + h - r[3], r[3], r[3], 0, hp, hp);
                lineTo(p, x, y + r[0]);
                arc(p, x + r[0], y + r[0], r[0], r[0], 0, 2 * hp, hp);
                close(p);
                moveTo(p, x, y);
                return true;
            }
            case 17: close(p); return true;
            default: return false;
        }
    }

    /** `nsh_core::canvas::arc_sweep`. */
    private static float sweep(float start, float end, boolean ccw) {
        double tau = Math.PI * 2;
        if (!ccw) return (float) (end - start >= tau ? tau : mod(end - start, tau));
        return (float) (start - end >= tau ? -tau : -mod(start - end, tau));
    }

    private static double mod(double a, double b) {
        double r = a % b;
        return r < 0 ? r + b : r;
    }

    /** `nsh_core::canvas::fit_radii`. */
    private static float[] fitRadii(float w, float h, float[] r) {
        for (int k = 0; k < 4; k++) r[k] = Math.max(0, r[k]);
        w = Math.abs(w);
        h = Math.abs(h);
        float scale = 1;
        float[] sides = {r[0] + r[1], r[2] + r[3], r[0] + r[3], r[1] + r[2]};
        float[] limits = {w, w, h, h};
        for (int k = 0; k < 4; k++) if (sides[k] > 0) scale = Math.min(scale, limits[k] / sides[k]);
        for (int k = 0; k < 4; k++) r[k] *= scale;
        return r;
    }

    /** An elliptical arc as cubics (at most a quarter turn each), connected to the current point. */
    private void arc(Path p, float cx, float cy, float rx, float ry, float rotation, float start, float sweep) {
        int segments = Math.max(1, (int) Math.ceil(Math.abs(sweep) / (Math.PI / 2) - 1e-6));
        double step = sweep / (double) segments;
        double k = 4.0 / 3.0 * Math.tan(step / 4);
        double cr = Math.cos(rotation), sr = Math.sin(rotation);
        double t = start;
        double x0 = Math.cos(t), y0 = Math.sin(t);
        float sx = (float) (cx + rx * x0 * cr - ry * y0 * sr), sy = (float) (cy + rx * x0 * sr + ry * y0 * cr);
        lineTo(p, sx, sy);
        for (int n = 0; n < segments; n++) {
            double t2 = t + step;
            double c1 = Math.cos(t), s1 = Math.sin(t), c2 = Math.cos(t2), s2 = Math.sin(t2);
            // Points on the unit circle, then scaled and rotated.
            double ax = c1 - k * s1, ay = s1 + k * c1;
            double bx = c2 + k * s2, by = s2 - k * c2;
            cubicTo(p,
                    (float) (cx + rx * ax * cr - ry * ay * sr), (float) (cy + rx * ax * sr + ry * ay * cr),
                    (float) (cx + rx * bx * cr - ry * by * sr), (float) (cy + rx * bx * sr + ry * by * cr),
                    (float) (cx + rx * c2 * cr - ry * s2 * sr), (float) (cy + rx * c2 * sr + ry * s2 * cr));
            t = t2;
        }
    }

    /**
     * Canvas `arcTo` geometry in user space, kept in a static nested class with no Android types so plain-JDK
     * tests can exercise it directly.
     */
    static final class ArcTo {
        /**
         * Solves the arc tangent to `(x0, y0) -> (x1, y1)` and `(x1, y1) -> (x2, y2)` with radius `r`.
         * Writes `{cx, cy, start, sweep}` into `out` and returns true; returns false when the corner
         * degenerates to a straight line to `(x1, y1)`.
         */
        static boolean solve(
                double x0, double y0, double x1, double y1, double x2, double y2, double r,
                double[] out) {
            double ux = x0 - x1, uy = y0 - y1;
            double vx = x2 - x1, vy = y2 - y1;
            double lu = Math.hypot(ux, uy), lv = Math.hypot(vx, vy);
            if (!(r > 0) || !Double.isFinite(r)
                    || !(lu >= 1e-9) || !Double.isFinite(lu)
                    || !(lv >= 1e-9) || !Double.isFinite(lv)) {
                return false;
            }
            ux /= lu; uy /= lu;
            vx /= lv; vy /= lv;
            double cross = ux * vy - uy * vx;
            if (!(Math.abs(cross) >= 1e-9)) return false;
            double half = Math.atan2(Math.abs(cross), ux * vx + uy * vy) / 2.0;
            // From p1 to the tangent points, and to the center along the angle bisector.
            double tangent = r / Math.tan(half);
            double bx = ux + vx, by = uy + vy;
            double lb = Math.hypot(bx, by);
            if (!(lb >= 1e-9)) return false;
            double toCenter = r / Math.sin(half);
            double cx = x1 + bx / lb * toCenter;
            double cy = y1 + by / lb * toCenter;
            double tx0 = x1 + ux * tangent, ty0 = y1 + uy * tangent;
            double tx2 = x1 + vx * tangent, ty2 = y1 + vy * tangent;
            double a0 = Math.atan2(ty0 - cy, tx0 - cx);
            double a2 = Math.atan2(ty2 - cy, tx2 - cx);
            // The short way round: the arc between the tangent points is under a half turn.
            double sweep = a2 - a0;
            if (sweep > Math.PI) sweep -= 2 * Math.PI;
            else if (sweep < -Math.PI) sweep += 2 * Math.PI;
            if (!Double.isFinite(cx) || !Double.isFinite(cy)
                    || !Double.isFinite(a0) || !Double.isFinite(sweep)) {
                return false;
            }
            out[0] = cx;
            out[1] = cy;
            out[2] = a0;
            out[3] = sweep;
            return true;
        }
    }

    /** Canvas `arcTo`: the arc tangent to the lines to (x1, y1) and from it to (x2, y2). */
    private void arcTo(Path p, float x1, float y1, float x2, float y2, float r) {
        if (!hasPoint) {
            moveTo(p, x1, y1);
            return;
        }
        // The current point, back in user space.
        float x0 = curX, y0 = curY;
        if (!s.identity()) {
            if (!s.ctm.invert(inverse)) return;
            pts[0] = curX;
            pts[1] = curY;
            inverse.mapPoints(pts, 0, pts, 0, 1);
            x0 = pts[0];
            y0 = pts[1];
        }
        if (!ArcTo.solve(x0, y0, x1, y1, x2, y2, r, arcToOut)) {
            lineTo(p, x1, y1);
            return;
        }
        arc(p, (float) arcToOut[0], (float) arcToOut[1], r, r, 0, (float) arcToOut[2], (float) arcToOut[3]);
    }

    // --- Painting -------------------------------------------------------------

    private static int withAlpha(int color, float alpha) {
        int a = Math.round(((color >>> 24) & 0xff) * alpha);
        return (a << 24) | (color & 0x00ffffff);
    }

    /** Sets the paint's color or shader for the fill or stroke style; `local` maps the gradient's space. */
    private void applyStyle(boolean fill, Matrix local) {
        int kind = fill ? s.fillKind : s.strokeKind;
        int at = fill ? s.fillAt : s.strokeAt;
        if (at == 0) {
            // Never set: black.
            paint.setColor(withAlpha(0xff000000, s.alpha));
            return;
        }
        if (kind == 0) {
            paint.setColor(withAlpha(code[at], s.alpha));
        } else if (kind == 1) {
            animated();
            int slot = code[at];
            int color = slot < slots.length ? Float.floatToRawIntBits(slots[slot]) : 0;
            paint.setColor(withAlpha(color, s.alpha));
        } else {
            paint.setColor(withAlpha(0xff000000, s.alpha));
            Shader shader = gradient(at, local);
            if (shader != null) paint.setShader(shader);
        }
    }

    /** The gradient at `at`, its coordinates mapped by `local`. */
    private Shader gradient(int at, Matrix local) {
        int shape = code[at++];
        float[] g = new float[shape == 0 ? 4 : shape == 1 ? 6 : 3];
        for (int k = 0; k < g.length; k++) g[k] = Float.intBitsToFloat(code[at++]);
        int n = code[at++];
        if (n == 0) return null;
        int[] colors = new int[Math.max(2, n)];
        float[] positions = new float[Math.max(2, n)];
        for (int k = 0; k < n; k++) {
            positions[k] = Float.intBitsToFloat(code[at++]);
            colors[k] = code[at++];
        }
        if (n == 1) {
            colors[1] = colors[0];
            positions[1] = 1;
        }
        Shader shader;
        Matrix m = new Matrix(local);
        switch (shape) {
            case 0:
                shader = new LinearGradient(g[0], g[1], g[2], g[3], colors, positions, Shader.TileMode.CLAMP);
                break;
            case 1: {
                // Android's radial gradients have one circle (the end one):
                // the start circle's radius becomes where the stops begin.
                float r1 = Math.max(1e-3f, g[5]);
                float shift = Math.max(0, Math.min(1, g[2] / r1));
                for (int k = 0; k < positions.length; k++) positions[k] = shift + positions[k] * (1 - shift);
                shader = new RadialGradient(g[3], g[4], r1, colors, positions, Shader.TileMode.CLAMP);
                break;
            }
            default:
                shader = new SweepGradient(g[1], g[2], colors, positions);
                // Its start angle, inside the canvas transform.
                m.preRotate((float) Math.toDegrees(g[0]), g[1], g[2]);
        }
        shader.setLocalMatrix(m);
        return shader;
    }

    /** Whether the current state casts a shadow. */
    private boolean shadowed() {
        return s.shadowColor >>> 24 != 0 && (s.shadowBlur > 0 || s.shadowX != 0 || s.shadowY != 0);
    }

    /** Canvas blurs by half the radius as the deviation, taken as a radius of Skia's (`setShadowLayer`'s). */
    private float shadowRadius() {
        return Math.max(0.01f, s.shadowBlur / 2);
    }

    private void compositing() {
        if (shadowed()) {
            paint.setShadowLayer(shadowRadius(), s.shadowX, s.shadowY, withAlpha(s.shadowColor, s.alpha));
        }
        blending();
    }

    private void blending() {
        if (s.composite != 0) {
            if (Build.VERSION.SDK_INT >= 29) paint.setBlendMode(blend(s.composite));
            else paint.setXfermode(new PorterDuffXfermode(porterDuff(s.composite)));
        }
    }

    /** Fills `p`; `shape` is its elements as kept for a shadow mask's key, if they are. */
    private void fill(Canvas canvas, Path p, CanvasShadows.Shape shape) {
        paint.set(BLANK);
        paint.setAntiAlias(true);
        paint.setStyle(Paint.Style.FILL);
        applyStyle(true, s.ctm);
        if (shadowed() && !maskShadow(canvas, p, shape)) {
            paint.setShadowLayer(shadowRadius(), s.shadowX, s.shadowY, withAlpha(s.shadowColor, s.alpha));
        }
        blending();
        canvas.drawPath(p, paint);
    }

    // --- Shadow masks (CanvasShadows) -----------------------------------------

    /**
     * Draws the shadow of filling `p` (view space) from a blurred mask, as Skia's shadow layer would (the shadow, then
     * the shape, both with the paint's blend mode): from the cache when `shape` keys it, else, where shadow layers do
     * not draw, from a mask blurred for this draw alone. False when the caller sets the shadow layer instead.
     *
     * Only a solid fill drawn `source-over` or `lighter`: a mask's transparent pixels leave what is under them as the
     * blur's coverage does, and the shadow layer paints a gradient's shader (not the shadow color).
     */
    private boolean maskShadow(Canvas canvas, Path p, CanvasShadows.Shape shape) {
        if (s.fillKind == 2 && s.fillAt != 0) return false;
        if (s.composite != 0 && s.composite != 8) return false;
        if (shadows == null && shadowLayers) return false;
        // The shadow layer's deviation is in the canvas's space (respecting its matrix): at `scale` in device
        // pixels. Skia takes a radius r as the deviation 0.57735 r + 0.5 (`setShadowLayer` and `BlurMaskFilter`
        // alike), so the mask's radius gives the same deviation in device pixels.
        float sigma = scale * (0.57735f * shadowRadius() + 0.5f);
        float radius = Math.max(0.01f, (sigma - 0.5f) / 0.57735f);
        // The offset moves with the canvas's matrix too, not the drawing's transform (already in `p`).
        float dx = s.shadowX * scale, dy = s.shadowY * scale;
        boolean evenOdd = p.getFillType() == Path.FillType.EVEN_ODD;
        CanvasShadows cache = shadows;
        if (cache != null && shape != null && cache.prepare(shape, scale, sigma, evenOdd, dx, dy)) {
            long now = System.nanoTime();
            CanvasShadows.Entry entry = cache.find(now);
            if (entry == null && cache.admits(cache.maskWidth * cache.maskHeight, now)) {
                Bitmap mask = blurredMask(keyPath(cache), cache.maskWidth, cache.maskHeight, radius);
                if (mask != null) entry = cache.insert(mask, cache.maskWidth * cache.maskHeight, now);
            }
            if (entry != null) {
                drawMask(canvas, (Bitmap) entry.mask, cache.originX - entry.margin, cache.originY - entry.margin,
                        cache.bandColumn, cache.extraX, cache.bandRow, cache.extraY);
                return true;
            }
        }
        if (shadowLayers) return false;
        // No shadow layers here: this shadow blurs for this draw alone, at whole pixels.
        p.computeBounds(maskBounds, true);
        float left = maskBounds.left * scale + dx, top = maskBounds.top * scale + dy;
        int m = CanvasShadows.margin(sigma);
        float w = maskBounds.width() * scale + 2 * m + 1, h = maskBounds.height() * scale + 2 * m + 1;
        if (!(w <= MAX_UNCACHED_SIDE && h <= MAX_UNCACHED_SIDE && Math.abs(left) < 1e7f && Math.abs(top) < 1e7f)) {
            return true;
        }
        int x = (int) Math.floor(left) - m, y = (int) Math.floor(top) - m;
        maskMatrix.setScale(scale, scale);
        maskMatrix.postTranslate(dx - x, dy - y);
        p.transform(maskMatrix, maskPath);
        maskPath.setFillType(p.getFillType());
        Bitmap mask = blurredMask(maskPath, (int) Math.ceil(w), (int) Math.ceil(h), radius);
        if (mask != null) drawMask(canvas, mask, x, y, -1, 0, -1, 0);
        return true;
    }

    /** A mask blurred for one draw is at most this many pixels a side (a shadow larger is not drawn). */
    private static final int MAX_UNCACHED_SIDE = 4096;

    /** The path of `cache`'s prepared key, placed in its mask: its bounds start at the margin plus the quarter. */
    private Path keyPath(CanvasShadows cache) {
        Path p = maskPath;
        p.rewind();
        int[] key = cache.key;
        float x0 = cache.margin + cache.quarterX / 4f, y0 = cache.margin + cache.quarterY / 4f;
        int k = 0, end = cache.keyLength - CanvasShadows.TRAILER;
        while (k < end) {
            int verb = key[k++];
            switch (verb) {
                case CanvasShadows.MOVE: p.moveTo(x0 + key[k] / 64f, y0 + key[k + 1] / 64f); k += 2; break;
                case CanvasShadows.LINE: p.lineTo(x0 + key[k] / 64f, y0 + key[k + 1] / 64f); k += 2; break;
                case CanvasShadows.QUAD:
                    p.quadTo(x0 + key[k] / 64f, y0 + key[k + 1] / 64f, x0 + key[k + 2] / 64f, y0 + key[k + 3] / 64f);
                    k += 4;
                    break;
                case CanvasShadows.CUBIC:
                    p.cubicTo(x0 + key[k] / 64f, y0 + key[k + 1] / 64f, x0 + key[k + 2] / 64f, y0 + key[k + 3] / 64f,
                            x0 + key[k + 4] / 64f, y0 + key[k + 5] / 64f);
                    k += 6;
                    break;
                default: p.close();
            }
        }
        p.setFillType(key[end] == 1 ? Path.FillType.EVEN_ODD : Path.FillType.WINDING);
        return p;
    }

    /** `p` (in the mask's pixels) filled and blurred by `radius` in software into an `ALPHA_8` bitmap. */
    private Bitmap blurredMask(Path p, int width, int height, float radius) {
        if (width <= 0 || height <= 0) return null;
        Bitmap mask;
        try {
            mask = Bitmap.createBitmap(width, height, Bitmap.Config.ALPHA_8);
        } catch (OutOfMemoryError | IllegalArgumentException e) {
            return null;
        }
        blurPaint.reset();
        blurPaint.setAntiAlias(true);
        blurPaint.setStyle(Paint.Style.FILL);
        blurPaint.setMaskFilter(new BlurMaskFilter(radius, BlurMaskFilter.Blur.NORMAL));
        new Canvas(mask).drawPath(p, blurPaint);
        return mask;
    }

    /**
     * Draws `mask` with the shadow's color at (`x`, `y`) device pixels, with the paint's blend mode; its column
     * `column` repeated `extraX` more times and its row `row` `extraY` more times (stretchable bands, -1: none).
     */
    private void drawMask(Canvas canvas, Bitmap mask, int x, int y, int column, int extraX, int row, int extraY) {
        Paint p = maskPaint;
        p.reset();
        p.setFilterBitmap(true);
        // An ALPHA_8 bitmap is drawn in the paint's color.
        p.setColor(withAlpha(s.shadowColor, s.alpha));
        if (s.composite == 8) {
            if (Build.VERSION.SDK_INT >= 29) p.setBlendMode(BlendMode.PLUS);
            else p.setXfermode(ADD);
        }
        canvas.save();
        // Device pixels: the mask's land on the canvas's.
        canvas.scale(1 / scale, 1 / scale);
        if (column < 0 && row < 0) {
            canvas.drawBitmap(mask, x, y, p);
        } else {
            int nx = slices(slicesX, mask.getWidth(), x, column, extraX);
            int ny = slices(slicesY, mask.getHeight(), y, row, extraY);
            for (int j = 0; j < ny; j += 4) {
                for (int i = 0; i < nx; i += 4) {
                    int[] a = slicesX, b = slicesY;
                    maskSource.set(a[i], b[j], a[i + 1], b[j + 1]);
                    maskTarget.set(a[i + 2], b[j + 2], a[i + 3], b[j + 3]);
                    // A repeated row or column is stretched without filtering (every target pixel is that line).
                    p.setFilterBitmap(a[i + 3] - a[i + 2] == a[i + 1] - a[i] && b[j + 3] - b[j + 2] == b[j + 1] - b[j]);
                    canvas.drawBitmap(mask, maskSource, maskTarget, p);
                }
            }
        }
        canvas.restore();
    }

    /**
     * The slices along one axis of a mask `size` pixels long drawn at `at`: the whole of it, or (with a band at
     * `line`) what precedes the line and the line itself, the line repeated `extra` times, and what follows. Fills
     * `out` with source start and end, target start and end per slice; returns how many ints it filled.
     */
    private static int slices(int[] out, int size, int at, int line, int extra) {
        if (line < 0 || line >= size || extra <= 0) {
            out[0] = 0; out[1] = size; out[2] = at; out[3] = at + size;
            return 4;
        }
        out[0] = 0; out[1] = line + 1; out[2] = at; out[3] = at + line + 1;
        out[4] = line; out[5] = line + 1; out[6] = at + line + 1; out[7] = at + line + 1 + extra;
        int n = 8;
        if (line + 1 < size) {
            out[8] = line + 1; out[9] = size; out[10] = at + line + 1 + extra; out[11] = at + size + extra;
            n = 12;
        }
        return n;
    }

    private void stroke(Canvas canvas, Path p) {
        if (!s.identity() && !s.ctm.invert(inverse)) return;
        Path local = stable(p, true);
        if (local == p && !s.identity()) {
            local = strokeLocal;
            p.transform(inverse, local);
        }
        paint.set(BLANK);
        paint.setAntiAlias(true);
        paint.setStyle(Paint.Style.STROKE);
        paint.setStrokeWidth(s.lineWidth);
        paint.setStrokeCap(s.cap == 1 ? Paint.Cap.ROUND : s.cap == 2 ? Paint.Cap.SQUARE : Paint.Cap.BUTT);
        paint.setStrokeJoin(s.join == 1 ? Paint.Join.ROUND : s.join == 2 ? Paint.Join.BEVEL : Paint.Join.MITER);
        paint.setStrokeMiter(s.miter);
        if (s.dash != null && s.dash.length >= 2) {
            float total = 0;
            for (float d : s.dash) total += d;
            if (total > 0) paint.setPathEffect(new DashPathEffect(s.dash, s.dashOffset));
        }
        applyStyle(false, identity);
        compositing();
        if (s.identity()) {
            canvas.drawPath(local, paint);
            return;
        }
        canvas.save();
        canvas.concat(s.ctm);
        canvas.drawPath(local, paint);
        canvas.restore();
    }

    private void text(Canvas canvas, String text, float x, float y, float max, boolean stroke) {
        if (text.isEmpty()) return;
        paint.reset();
        paint.setAntiAlias(true);
        paint.setTextSize(s.fontSize);
        paint.setTypeface(TextLayouts.typeface(s.family, s.fontWeight, s.italic));
        // `fontVariantNumeric` replaces the font's number forms (bits as
        // `nsh_core::FontVariant`: 1 is small caps).
        String features = TextLayouts.features(s.numeric != 0 ? (s.variant & 1) | s.numeric : s.variant);
        if (features != null) paint.setFontFeatureSettings(features);
        float width = paint.measureText(text);
        Paint.FontMetrics fm = paint.getFontMetrics();
        float ascent = -fm.ascent, descent = fm.descent;
        float dx;
        switch (s.align) {
            case 4: dx = -width / 2; break; // center
            case 1: case 3: dx = -width; break; // end, right
            default: dx = 0;
        }
        float down;
        switch (s.baseline) {
            case 1: down = ascent; break;
            case 2: down = ascent * 0.8f; break;
            case 3: down = (ascent - descent) / 2; break;
            case 4: case 5: down = -descent; break;
            default: down = 0;
        }
        float squeeze = !Float.isNaN(max) && max < width && width > 0 ? Math.max(0, max / width) : 1;
        if (stroke) {
            paint.setStyle(Paint.Style.STROKE);
            paint.setStrokeWidth(s.lineWidth);
        }
        applyStyle(!stroke, identity);
        compositing();
        canvas.save();
        canvas.concat(s.ctm);
        canvas.translate(x, y + down);
        canvas.scale(squeeze, 1);
        canvas.drawText(text, dx, 0, paint);
        canvas.restore();
    }

    /**
     * `drawImage`: the source in the image's pixels; a missing destination size is the source's pixels over
     * `density`, the file name's (`@3x`, as an `Image`'s), never the screen's.
     */
    private void image(Canvas canvas, String uri, boolean hasSource, float sx, float sy, float sw, float sh,
            float density, float dx, float dy, float dw, float dh) {
        Images.Image image = images.get(uri);
        if (image == null) return;
        Rect source = null;
        if (hasSource) source = new Rect(Math.round(sx), Math.round(sy), Math.round(sx + sw), Math.round(sy + sh));
        if (Float.isNaN(dw)) dw = (hasSource ? sw : image.width) / density;
        if (Float.isNaN(dh)) dh = (hasSource ? sh : image.height) / density;
        paint.set(BLANK);
        paint.setFilterBitmap(true);
        paint.setAlpha(Math.round(s.alpha * 255));
        compositing();
        canvas.save();
        canvas.concat(s.ctm);
        RectF dest = new RectF(dx, dy, dx + dw, dy + dh);
        if (image.content instanceof Bitmap) {
            Bitmap bitmap = (Bitmap) image.content;
            if (source != null && image.width > 0) {
                // The source is in the image's pixels; the bitmap may be smaller.
                float k = bitmap.getWidth() / (float) image.width;
                source.set(Math.round(source.left * k), Math.round(source.top * k),
                        Math.round(source.right * k), Math.round(source.bottom * k));
            }
            canvas.drawBitmap(bitmap, source, dest, paint);
        } else if (image.content instanceof Drawable) {
            Drawable d = (Drawable) image.content;
            canvas.clipRect(dest);
            d.setBounds(Math.round(dest.left), Math.round(dest.top), Math.round(dest.right), Math.round(dest.bottom));
            d.draw(canvas);
        }
        canvas.restore();
    }

    @TargetApi(29)
    private static BlendMode blend(int c) {
        switch (c) {
            case 1: return BlendMode.SRC_IN;
            case 2: return BlendMode.SRC_OUT;
            case 3: return BlendMode.SRC_ATOP;
            case 4: return BlendMode.DST_OVER;
            case 5: return BlendMode.DST_IN;
            case 6: return BlendMode.DST_OUT;
            case 7: return BlendMode.DST_ATOP;
            case 8: return BlendMode.PLUS;
            case 9: return BlendMode.SRC;
            case 10: return BlendMode.XOR;
            case 11: return BlendMode.MULTIPLY;
            case 12: return BlendMode.SCREEN;
            case 13: return BlendMode.OVERLAY;
            case 14: return BlendMode.DARKEN;
            case 15: return BlendMode.LIGHTEN;
            case 16: return BlendMode.COLOR_DODGE;
            case 17: return BlendMode.COLOR_BURN;
            case 18: return BlendMode.HARD_LIGHT;
            case 19: return BlendMode.SOFT_LIGHT;
            case 20: return BlendMode.DIFFERENCE;
            case 21: return BlendMode.EXCLUSION;
            case 22: return BlendMode.HUE;
            case 23: return BlendMode.SATURATION;
            case 24: return BlendMode.COLOR;
            case 25: return BlendMode.LUMINOSITY;
            default: return BlendMode.SRC_OVER;
        }
    }

    private static PorterDuff.Mode porterDuff(int c) {
        switch (c) {
            case 1: return PorterDuff.Mode.SRC_IN;
            case 2: return PorterDuff.Mode.SRC_OUT;
            case 3: return PorterDuff.Mode.SRC_ATOP;
            case 4: return PorterDuff.Mode.DST_OVER;
            case 5: return PorterDuff.Mode.DST_IN;
            case 6: return PorterDuff.Mode.DST_OUT;
            case 7: return PorterDuff.Mode.DST_ATOP;
            case 8: return PorterDuff.Mode.ADD;
            case 9: return PorterDuff.Mode.SRC;
            case 10: return PorterDuff.Mode.XOR;
            case 11: return PorterDuff.Mode.MULTIPLY;
            case 12: return PorterDuff.Mode.SCREEN;
            case 13: return PorterDuff.Mode.OVERLAY;
            case 14: return PorterDuff.Mode.DARKEN;
            case 15: return PorterDuff.Mode.LIGHTEN;
            default: return PorterDuff.Mode.SRC_OVER;
        }
    }
}
