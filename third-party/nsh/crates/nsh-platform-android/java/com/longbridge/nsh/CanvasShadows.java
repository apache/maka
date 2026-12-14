package com.longbridge.nsh;

import java.util.ArrayList;

/**
 * Blurred canvas shadows drawn from cached masks instead of blurred per draw: the keys and the cache of
 * {@link CanvasPainter}'s fill shadows, as {@code nsh-platform-apple} {@code canvas_shadow.rs} does for macOS and iOS.
 *
 * <p>{@code Paint.setShadowLayer} makes Skia blur a mask of the shape each time it is drawn: on a hardware canvas
 * the blur runs on the CPU (RenderThread) and the mask is uploaded as a texture, and Skia's own mask cache is keyed
 * on the shape's position to the subpixel, so shapes that move every frame (a glow on every note of a falling-notes
 * view) blur and upload again every frame, churning CPU and memory. Such a drawing repeats its shapes, and a fill's
 * shadow only depends on the shape and the blur: the painter blurs it once into an {@code ALPHA_8} bitmap (a quarter
 * of an ARGB one) and draws that bitmap with a paint of the shadow's color where the shadow falls, a texture already
 * on the GPU. One mask serves every shadow color and global alpha.
 *
 * <p>A shape is the same when its path, in the painter's device pixels and relative to its bounds' start, matches to
 * 1/64 of a pixel, and where its shadow starts (the bounds' start plus the offset) falls on the same quarter of a
 * pixel: the mask is then drawn at whole pixels, at most an eighth of a pixel from where Skia would blur it. From a
 * deviation of {@link #WHOLE_PIXEL_SIGMA} the mask is placed at the nearest whole pixel: half a pixel is lost in a
 * Gaussian that wide, and a shape moving by fractions of a pixel would otherwise need four masks per axis.
 *
 * <p>The offset is not rounded. Core Graphics moves a shadow by its device offset rounded to whole pixels, and
 * Apple's cache does so too; Skia does not: its shadow layer ({@code BlurDrawLooper} from API 31, {@code
 * SkBlurDrawLooper} before) translates the canvas by the offset and draws the shape with a blur mask filter there,
 * and the mask is rasterized at the shape's subpixel position (in software and on the GPU alike). So the shadow's
 * start here is the bounds' start plus the exact device offset, and its quarter pixel picks the mask, as for a
 * shape moved by a fraction of a pixel: cache hits and shadow-layer fallbacks fall in the same place.
 *
 * <p>Shapes that differ only in the length of straight sides (notes of one width but many heights) share a mask:
 * a band of the shape that only straight lines across it cross casts the same shadow along all but the ends of it,
 * so the key holds the band shrunk to a fixed length and the mask is drawn with its middle row (or column) repeated
 * over the length removed ({@link #prepare}). Without that, every note of another height misses, and a drawing of
 * more than {@link #MAX_ENTRIES} of them cycles through the cache.
 *
 * <p>Limits: {@link #MAX_ENTRIES} masks and {@link #MAX_PIXELS} pixels, the least recently drawn going first. When a
 * drawing repeats more shapes than that, a miss does not push out a mask drawn within {@link #IN_USE_NANOS}: that
 * shape keeps Skia's shadow layer, so the masks kept keep hitting instead of every shape paying for a blur and for a
 * mask that is gone before it is drawn again. Paths of more than {@link #MAX_ELEMENTS} elements (comparing them
 * costs about what the blur does) and masks larger than {@link #MAX_SIDE} a side (a backdrop-sized shadow, drawn
 * once, not repeated) are not cached.
 *
 * <p>One cache for the UI thread ({@link #UI}), shared by every {@link CanvasBox}: the limits are per process, as
 * Apple's are per thread, so many canvases do not multiply them, and an animation's shapes repeat across canvases
 * too. Offscreen renders paint once on their own thread and keep Skia's shadows. {@link Caches} lets go of the masks
 * under memory pressure ({@link #clearCaches}); display lists still drawing one keep it until they are replaced.
 *
 * <p>Plain JDK: the masks are opaque objects here (the painter's {@code Bitmap}s), so the keys and the eviction are
 * tested without Android ({@code CanvasShadowsTest}). One thread.
 */
final class CanvasShadows {
    /** Shapes with more path elements keep Skia's shadow layer. */
    static final int MAX_ELEMENTS = 256;
    /** Masks kept, and their pixels (bytes, as {@code ALPHA_8}). */
    static final int MAX_ENTRIES = 128;
    static final long MAX_PIXELS = 8L << 20;
    /** A larger mask keeps Skia's shadow layer. */
    static final int MAX_SIDE = 1024;
    /** Deviations (device pixels) from which masks are placed at whole pixels (Apple's blur of 24). */
    static final float WHOLE_PIXEL_SIGMA = 12;
    /** A mask drawn this recently is in use and is not evicted for another. */
    static final long IN_USE_NANOS = 250_000_000L;

    /** Path verbs of a {@link Shape}. */
    static final int MOVE = 0, LINE = 1, QUAD = 2, CUBIC = 3, CLOSE = 4;

    /** The UI thread's cache. */
    static final CanvasShadows UI = new CanvasShadows();

    /** Lets go of the UI thread's masks ({@link Caches}, UI thread). */
    static void clearCaches() {
        UI.clear();
    }

    /**
     * A path's elements as the painter adds them to its {@code Path}, in view space (the canvas transform applied):
     * Android's {@code PathIterator} is API 34, and these arrays are allocated once per painter.
     */
    static final class Shape {
        final int[] verbs = new int[MAX_ELEMENTS];
        final float[] points = new float[MAX_ELEMENTS * 6];
        int verbCount, pointCount;
        /** More than {@link #MAX_ELEMENTS} elements: not cached. */
        boolean overflow;

        void reset() {
            verbCount = 0;
            pointCount = 0;
            overflow = false;
        }

        /** Adds an element of `verb` with its `n` points from `pts` (x, y pairs). */
        void add(int verb, float[] pts, int n) {
            if (verbCount == MAX_ELEMENTS) {
                overflow = true;
                return;
            }
            verbs[verbCount++] = verb;
            for (int k = 0; k < 2 * n; k++) points[pointCount++] = pts[k];
        }
    }

    static final class Entry {
        final int[] key;
        final int hash;
        /** The blurred mask (a {@code Bitmap}) and how far it reaches past the shape's bounds. */
        final Object mask;
        final int margin;
        final int pixels;
        long used, usedAt;

        Entry(int[] key, int hash, Object mask, int margin, int pixels) {
            this.key = key;
            this.hash = hash;
            this.mask = mask;
            this.margin = margin;
            this.pixels = pixels;
        }
    }

    private final ArrayList<Entry> entries = new ArrayList<>();
    private long pixels, clock;

    // The last {@link #prepare}d shadow, read by the painter.
    /**
     * The key: verbs and coordinates (1/64 pixels from the bounds' start, bands shortened), then {@link #TRAILER}
     * words: the rule, deviation, quarters and the bands' middle columns and rows.
     */
    final int[] key = new int[MAX_ELEMENTS * 7 + TRAILER];
    static final int TRAILER = 6;
    int keyLength, hash;
    /** The whole pixel and quarter where the shadow's bounds start, and the mask's margin and size. */
    int originX, originY, quarterX, quarterY, margin, maskWidth, maskHeight;
    /**
     * Stretchable bands ({@link #prepare}): the mask's column and row repeated, -1 for none, and how many more times
     * they are drawn.
     */
    int bandColumn, bandRow, extraX, extraY;

    /** 1/64 of a pixel: the unit of keys and bands. */
    private static final int UNIT = 64;

    // Scratch, so that a lookup allocates nothing: the points in 1/64 pixels from the bounds' start (x, y), the
    // path's segments, one axis's distinct coordinates, and the straight lines across two neighboring gaps.
    private final int[] units = new int[MAX_ELEMENTS * 6];
    /** Per segment: its start point, and its other points (first to last, contiguous); whether it is a line. */
    private final int[] segmentFrom = new int[MAX_ELEMENTS * 2], segmentFirst = new int[MAX_ELEMENTS * 2];
    private final int[] segmentLast = new int[MAX_ELEMENTS * 2];
    private final boolean[] segmentLine = new boolean[MAX_ELEMENTS * 2];
    private int segmentCount;
    private final int[] values = new int[MAX_ELEMENTS * 3];
    private long[] crossing = new long[MAX_ELEMENTS * 2], previous = new long[MAX_ELEMENTS * 2];
    private int crossingCount, previousCount;
    /** The band {@link #band} found, and the one {@link #shorten} made of it (1/64 pixels). */
    int bandStart, bandEnd, bandLength, bandShift, bandRemoved;

    /**
     * Keys the shadow of filling `shape` at `scale` device pixels per view point, blurred by `sigma` device pixels and
     * moved by `offsetX`, `offsetY` device pixels. False when it is not cached: a long path, a large or non-finite
     * one.
     *
     * <p>Stretchable bands, as Apple's ({@code canvas_shadow.rs}, the same algorithm and constants): a row of a
     * Gaussian shadow depends only on the shape within three deviations of it. Where a horizontal band of the shape
     * is crossed by vertical lines alone (a rounded rectangle's sides between its corners; {@link #band}), every
     * shadow row farther than {@code pad = ceil(3 sigma) + 1} from both of the band's ends is the same. A band longer
     * than {@code 2 pad + 1} by a whole pixel or more is shortened to {@code 2 pad + 1} and a whole number of
     * quarters of a pixel (whole pixels for wide blurs) that lands its far end within an eighth of a pixel of its
     * place, counting the start's own rounding ({@link #shorten}); the mask of that shorter shape is drawn in three
     * slices, its middle row ({@link #bandRow}) repeated over the whole pixels removed ({@link #extraY}). The same
     * across: together nine slices. Notes of one width, corners and blur but any height then share a mask.
     */
    boolean prepare(Shape shape, float scale, float sigma, boolean evenOdd, float offsetX, float offsetY) {
        if (shape.overflow || shape.pointCount == 0 || !(sigma >= 0) || Float.isInfinite(sigma)) return false;
        int count = shape.pointCount;
        float[] p = shape.points;
        float loX = Float.POSITIVE_INFINITY, loY = Float.POSITIVE_INFINITY;
        float hiX = Float.NEGATIVE_INFINITY, hiY = Float.NEGATIVE_INFINITY;
        for (int k = 0; k < count; k += 2) {
            float x = p[k] * scale, y = p[k + 1] * scale;
            if (x != x || y != y) return false;
            loX = Math.min(loX, x);
            hiX = Math.max(hiX, x);
            loY = Math.min(loY, y);
            hiY = Math.max(hiY, y);
        }
        // Also false for infinities.
        if (!(hiX - loX < 1e7f && hiY - loY < 1e7f)) return false;
        for (int k = 0; k < count; k += 2) {
            units[k] = round(((double) p[k] * scale - loX) * UNIT);
            units[k + 1] = round(((double) p[k + 1] * scale - loY) * UNIT);
        }
        segments(shape);
        int sigma16 = round(sigma * 16.0);
        int m = margin(sigma16 / 16f);
        int steps = sigma >= WHOLE_PIXEL_SIGMA ? 1 : 4;
        // A band is shortened to this, so its middle row is farther than the blur reaches (three deviations,
        // `margin` less its room of two pixels, and a pixel) from both of its ends.
        int pad = m - 1;
        int minLength = (2 * pad + 1) * UNIT;
        int startX = 0, endX = 0, startY = 0, endY = 0, farX = 0, farY = 0;
        double endRealX = 0, endRealY = 0;
        margin = m;
        for (int axis = 0; axis < 2; axis++) {
            float lo = axis == 0 ? loX : loY, hi = axis == 0 ? hiX : hiY;
            float shadowAt = lo + (axis == 0 ? offsetX : offsetY);
            if (!(Math.abs(shadowAt) < 1e7f)) return false;
            long ph = phase(shadowAt, steps);
            int pixel = (int) (ph >> 8), quarter = (int) (ph & 0xff);
            // What the mask's start misses the shadow's by.
            int error = round(((double) shadowAt - pixel - quarter / 4.0) * UNIT);
            boolean banded = band(shape, axis, count / 2, minLength)
                    && shorten(bandStart, bandEnd, minLength, error, steps);
            int cut = banded
                    ? (int) Math.floor(bandStart / (double) UNIT + quarter / 4.0 + m + bandLength / (double) UNIT / 2)
                    : -1;
            float size = hi - lo - (banded ? bandShift / (float) UNIT : 0);
            if (!(size + 2 * m + 1 <= MAX_SIDE)) return false;
            if (axis == 0) {
                originX = pixel;
                quarterX = quarter;
                bandColumn = cut;
                extraX = banded ? bandRemoved : 0;
                startX = bandStart;
                endX = bandEnd;
                farX = bandStart + bandLength;
                if (banded) endRealX = endReal(shape, scale, 0, lo, bandEnd);
            } else {
                originY = pixel;
                quarterY = quarter;
                bandRow = cut;
                extraY = banded ? bandRemoved : 0;
                startY = bandStart;
                endY = bandEnd;
                farY = bandStart + bandLength;
                if (banded) endRealY = endReal(shape, scale, 1, lo, bandEnd);
            }
        }
        int n = 0, at = 0, extentX = 0, extentY = 0;
        for (int v = 0; v < shape.verbCount; v++) {
            int verb = shape.verbs[v];
            key[n++] = verb;
            int points = verb == MOVE || verb == LINE ? 1 : verb == QUAD ? 2 : verb == CUBIC ? 3 : 0;
            for (int k = 0; k < points; k++, at += 2) {
                key[n++] = bandColumn < 0 ? units[at]
                        : shifted(units[at], p[at] * scale - loX, startX, endX, endRealX, farX);
                key[n++] = bandRow < 0 ? units[at + 1]
                        : shifted(units[at + 1], p[at + 1] * scale - loY, startY, endY, endRealY, farY);
                extentX = Math.max(extentX, key[n - 2]);
                extentY = Math.max(extentY, key[n - 1]);
            }
        }
        // The mask's size from the key, so that one key makes one size.
        maskWidth = (int) Math.ceil(extentX / (double) UNIT + 2 * m + 1);
        maskHeight = (int) Math.ceil(extentY / (double) UNIT + 2 * m + 1);
        if (maskWidth > MAX_SIDE + 1 || maskHeight > MAX_SIDE + 1) return false;
        key[n++] = evenOdd ? 1 : 0;
        key[n++] = sigma16;
        key[n++] = quarterX;
        key[n++] = quarterY;
        key[n++] = bandColumn;
        key[n++] = bandRow;
        keyLength = n;
        int h = 1;
        for (int k = 0; k < n; k++) h = 31 * h + key[k];
        hash = h;
        return true;
    }

    /** `v` rounded half away from zero, as Rust's `f64::round` (Apple's keys). */
    static int round(double v) {
        return (int) (v < 0 ? -Math.floor(-v + 0.5) : Math.floor(v + 0.5));
    }

    /**
     * A point's coordinate in the key, its band shortened: `v` (1/64 pixels from the bounds) or, past the band, its
     * exact distance `real - endReal` past the band's end (device pixels) from the shortened band's end `far`.
     * Points inside the band (along its lines) move to its start. Counting the far part from the band's end and not
     * from the bounds keeps its 1/64 rounding the same whatever the band's length: shapes of any height share a key,
     * not only those whose heights match to 1/64 of a pixel.
     */
    static int shifted(int v, double real, int start, int end, double endReal, int far) {
        if (v >= end) return far + Math.max(0, round((real - endReal) * UNIT));
        if (v > start) return start;
        return v;
    }

    /** The exact coordinate (device pixels from the bounds) of the points of `axis` at `end` (1/64 pixels). */
    private double endReal(Shape shape, float scale, int axis, float lo, int end) {
        double best = Double.POSITIVE_INFINITY;
        for (int k = axis; k < shape.pointCount; k += 2) {
            if (units[k] == end) best = Math.min(best, (double) shape.points[k] * scale - lo);
        }
        return best;
    }

    /** The segments of `shape` (in {@link #units}' point indices), closing every subpath, as Apple's `segments`. */
    private void segments(Shape shape) {
        int n = 0, at = 0, current = -1, start = -1;
        boolean open = false;
        for (int i = 0; i < shape.verbCount; i++) {
            int verb = shape.verbs[i];
            if (verb == MOVE) {
                if (open) n = segment(n, current, start, start, true);
                open = false;
                current = start = at++;
            } else if (verb == CLOSE) {
                if (current >= 0) n = segment(n, current, start, start, true);
                open = false;
                current = start;
            } else {
                int points = verb == LINE ? 1 : verb == QUAD ? 2 : 3;
                if (current >= 0) {
                    n = segment(n, current, at, at + points - 1, verb == LINE);
                    open = true;
                }
                current = at + points - 1;
                if (start < 0) start = at;
                at += points;
            }
        }
        if (open) n = segment(n, current, start, start, true);
        segmentCount = n;
    }

    private int segment(int n, int from, int first, int last, boolean line) {
        segmentFrom[n] = from;
        segmentFirst[n] = first;
        segmentLast[n] = last;
        segmentLine[n] = line;
        return n + 1;
    }

    /** Whether segment `s` is a straight line across `axis` (keeping its other coordinate). */
    private boolean straight(int s, int axis) {
        int other = 1 - axis;
        return segmentLine[s] && units[2 * segmentFrom[s] + other] == units[2 * segmentFirst[s] + other];
    }

    private int segmentLow(int s, int axis) {
        int lo = units[2 * segmentFrom[s] + axis];
        for (int k = segmentFirst[s]; k <= segmentLast[s]; k++) lo = Math.min(lo, units[2 * k + axis]);
        return lo;
    }

    private int segmentHigh(int s, int axis) {
        int hi = units[2 * segmentFrom[s] + axis];
        for (int k = segmentFirst[s]; k <= segmentLast[s]; k++) hi = Math.max(hi, units[2 * k + axis]);
        return hi;
    }

    /**
     * The longest stretch, at least `minLength` long, along `axis` (0: x) through which the path's cross-section
     * stays the same: in {@link #bandStart}, {@link #bandEnd}; false for none. As Apple's `band`: the gaps between
     * the distinct coordinates of the points (control points included) are its pieces; a gap counts when only
     * straight lines across it span it (closing lines too, implicit ones included), and a curve or a slanted line
     * over it rules it out. Neighboring gaps join when the same lines (place and direction) cross both and no other
     * segment touches the coordinate between them: a point partway along a straight side does not split it.
     */
    boolean band(Shape shape, int axis, int points, int minLength) {
        int[] v = values;
        for (int k = 0; k < points; k++) v[k] = units[2 * k + axis];
        java.util.Arrays.sort(v, 0, points);
        int distinct = 0;
        for (int k = 0; k < points; k++) {
            if (distinct == 0 || v[k] != v[distinct - 1]) v[distinct++] = v[k];
        }
        boolean found = false, running = false;
        int from = 0;
        previousCount = 0;
        for (int k = 0; k + 1 < distinct; k++) {
            int start = v[k], end = v[k + 1];
            if (!crossings(axis, start, end)) {
                running = false;
                continue;
            }
            if (!(running && sameCrossings() && !touched(axis, start))) from = start;
            running = true;
            long[] t = crossing;
            crossing = previous;
            previous = t;
            previousCount = crossingCount;
            if (end - from >= minLength && (!found || end - from > bandEnd - bandStart)) {
                bandStart = from;
                bandEnd = end;
                found = true;
            }
        }
        return found;
    }

    /** The straight lines across `axis` that span `start` to `end` (place and direction, sorted) into
     * {@link #crossing}; false when a curve or a slanted line spans it. */
    private boolean crossings(int axis, int start, int end) {
        int other = 1 - axis;
        crossingCount = 0;
        for (int s = 0; s < segmentCount; s++) {
            if (segmentLow(s, axis) > start || segmentHigh(s, axis) < end) continue;
            if (!straight(s, axis)) return false;
            int across = units[2 * segmentFrom[s] + other];
            int direction = Integer.signum(units[2 * segmentFirst[s] + axis] - units[2 * segmentFrom[s] + axis]);
            crossing[crossingCount++] = ((long) across << 2) | (direction + 1);
        }
        java.util.Arrays.sort(crossing, 0, crossingCount);
        return true;
    }

    private boolean sameCrossings() {
        if (crossingCount != previousCount) return false;
        for (int k = 0; k < crossingCount; k++) if (crossing[k] != previous[k]) return false;
        return true;
    }

    /** Whether a segment other than a straight line across `axis` reaches the coordinate `at`. */
    private boolean touched(int axis, int at) {
        for (int s = 0; s < segmentCount; s++) {
            if (segmentLow(s, axis) <= at && segmentHigh(s, axis) >= at && !straight(s, axis)) return true;
        }
        return false;
    }

    /**
     * Shortens a band from `start` to `end` (1/64 pixels) to `minLength` and less than a pixel, losing whole pixels,
     * for a mask drawn with its start `error` (1/64 pixels) short of the shadow's: what the band keeps past
     * `minLength` is a whole number of steps (`steps` per pixel, rounded half to even) that lands the band's far
     * end, `error` included, within half a step of where it is. Sets {@link #bandLength}, {@link #bandShift} (how
     * far the points past it move back) and {@link #bandRemoved}; false when it loses no whole pixel. As Apple's
     * `shorten`: rounding the far end on its own would add the start's rounding to it.
     */
    boolean shorten(int start, int end, int minLength, int error, int steps) {
        int excess = end - start - minLength;
        int target = excess + error;
        int removed = Math.floorDiv(target, UNIT);
        int scaled = (target - removed * UNIT) * steps;
        int kept = scaled / UNIT, rest = scaled % UNIT;
        if (rest * 2 > UNIT || (rest * 2 == UNIT && kept % 2 == 1)) kept++;
        if (kept >= steps) {
            removed++;
            kept = 0;
        }
        kept = kept * UNIT / steps;
        if (removed < 1) return false;
        bandLength = minLength + kept;
        bandShift = excess - kept;
        bandRemoved = removed;
        return true;
    }

    /** How far past a shape its shadow mask reaches for a deviation of `sigma` (three deviations and room). */
    static int margin(float sigma) {
        return (int) Math.ceil(sigma * 3) + 2;
    }

    /**
     * The whole pixel at or below `at` and the quarter of a pixel past it (0–3), in `steps` per pixel (4, or 1 for
     * whole pixels), rounded to the nearest step: a start rounded up to the next pixel is that pixel's step 0.
     * Packed as {@code pixel << 8 | quarter}, so a lookup allocates nothing.
     */
    static long phase(float at, int steps) {
        double floor = Math.floor(at);
        // Half away from zero, as Apple's `phase` (the fraction is never negative).
        double step = Math.floor((at - floor) * steps + 0.5);
        long pixel = (long) floor;
        if (step >= steps) return (pixel + 1) << 8;
        return (pixel << 8) | (long) (step * 4 / steps);
    }

    /** The mask of the last prepared key, marked drawn at `now`; null when it is not cached. */
    Entry find(long now) {
        clock++;
        for (int k = 0, n = entries.size(); k < n; k++) {
            Entry e = entries.get(k);
            if (e.hash != hash || e.key.length != keyLength) continue;
            boolean same = true;
            for (int j = 0; j < keyLength && same; j++) same = e.key[j] == key[j];
            if (same) {
                e.used = clock;
                e.usedAt = now;
                return e;
            }
        }
        return null;
    }

    /**
     * Whether a mask of `pixels` may go in at `now`: it fits, or the masks it would push out (least recently drawn
     * first) are all out of use. Masks are marked drawn in the order of the clock, so those out of use are the
     * least recently drawn ones: it fits once all of them go, or not without pushing out one in use.
     */
    boolean admits(int pixels, long now) {
        int count = entries.size() + 1;
        long total = this.pixels + pixels;
        if (count <= MAX_ENTRIES && total <= MAX_PIXELS) return true;
        for (int k = 0, n = entries.size(); k < n; k++) {
            Entry e = entries.get(k);
            if (now - e.usedAt >= IN_USE_NANOS) {
                count--;
                total -= e.pixels;
            }
        }
        return count <= MAX_ENTRIES && total <= MAX_PIXELS;
    }

    /** Keeps `mask` for the last prepared key, drawn at `now`, pushing out the least recently drawn past the limits. */
    Entry insert(Object mask, int pixels, long now) {
        Entry entry = new Entry(java.util.Arrays.copyOf(key, keyLength), hash, mask, margin, pixels);
        entry.used = ++clock;
        entry.usedAt = now;
        entries.add(entry);
        this.pixels += pixels;
        while (entries.size() > MAX_ENTRIES || this.pixels > MAX_PIXELS) {
            int oldest = 0;
            for (int k = 1, n = entries.size(); k < n; k++) {
                if (entries.get(k).used < entries.get(oldest).used) oldest = k;
            }
            Entry e = entries.get(oldest);
            int last = entries.size() - 1;
            entries.set(oldest, entries.get(last));
            entries.remove(last);
            this.pixels -= e.pixels;
        }
        return entry;
    }

    int size() {
        return entries.size();
    }

    long pixels() {
        return pixels;
    }

    void clear() {
        entries.clear();
        pixels = 0;
    }
}
