package com.longbridge.nsh;

/**
 * Coverage for {@link CanvasShadows}, the keys and eviction of the canvas's cached shadow masks: a shape moved by
 * whole pixels or within a quarter of one hits, one at another quarter or of another size misses, shapes differing
 * only in the length of straight sides share a mask (stretchable bands), and a drawing repeating more shapes than
 * the cache holds keeps the masks in use instead of cycling through them. Plain JDK:
 *
 * <pre>
 * javac -d target/java-tests crates/nsh-platform-android/java/com/longbridge/nsh/CanvasShadows.java \
 *   crates/nsh-platform-android/tests/java/com/longbridge/nsh/CanvasShadowsTest.java
 * java -cp target/java-tests com.longbridge.nsh.CanvasShadowsTest
 * </pre>
 */
public final class CanvasShadowsTest {
    private static final long MS = 1_000_000L;

    public static void main(String[] args) {
        // phase: the whole pixel and the quarter, rounded to the nearest step.
        check("2.0 is pixel 2, quarter 0", CanvasShadows.phase(2.0f, 4) == (2L << 8));
        check("2.3 is pixel 2, quarter 1", CanvasShadows.phase(2.3f, 4) == (2L << 8 | 1));
        check("2.9 rounds up to pixel 3, quarter 0", CanvasShadows.phase(2.9f, 4) == (3L << 8));
        check("-0.25 is pixel -1, quarter 3", CanvasShadows.phase(-0.25f, 4) == (-1L << 8 | 3));
        check("whole pixels: 2.4 is pixel 2", CanvasShadows.phase(2.4f, 1) == (2L << 8));
        check("whole pixels: 2.6 is pixel 3", CanvasShadows.phase(2.6f, 1) == (3L << 8));

        CanvasShadows cache = new CanvasShadows();
        CanvasShadows.Shape shape = new CanvasShadows.Shape();
        float scale = 2.625f, sigma = 8;

        // A rectangle, then the same one 10 points lower (26.25 px: another quarter, so moved 10.25 px later too).
        rect(shape, 10, 20, 30, 8);
        check("a rectangle is keyed", cache.prepare(shape, scale, sigma, false, 0, 0));
        int[] first = java.util.Arrays.copyOf(cache.key, cache.keyLength);
        int originX = cache.originX, originY = cache.originY, quarterY = cache.quarterY;
        check("nothing cached yet", cache.find(0) == null);
        check("a first mask is admitted", cache.admits(cache.maskWidth * cache.maskHeight, 0));
        cache.insert("mask", cache.maskWidth * cache.maskHeight, 0);
        check("its margin is three deviations and room", cache.margin == 26);
        // 78.75 px wide, crossed by straight lines only: shrunk to 2 pad + 1 = 51 and the 0.75 past 27 whole pixels.
        check("its width is the shrunk band and margins", cache.maskWidth == (int) Math.ceil(51.75f + 2 * 26 + 1));
        check("27 whole pixels removed across", cache.extraX == 27);
        check("its height is the shape's and margins", cache.maskHeight == (int) Math.ceil(8 * scale + 2 * 26 + 1));
        check("too short to stretch down", cache.extraY == 0 && cache.bandRow == -1);

        rect(shape, 10, 20 + 4 / scale, 30, 8);
        cache.prepare(shape, scale, sigma, false, 0, 0);
        check("moved by whole pixels: the same key", same(first, cache));
        check("moved by whole pixels: the same quarter", cache.quarterY == quarterY);
        check("moved by whole pixels: the origin moves", cache.originY == originY + 4 && cache.originX == originX);
        check("moved by whole pixels: a hit", cache.find(MS) != null);

        rect(shape, 10, 20 + 4.05f / scale, 30, 8);
        cache.prepare(shape, scale, sigma, false, 0, 0);
        check("moved by a twentieth of a pixel: a hit", cache.find(MS) != null);

        rect(shape, 10, 20 + 4.5f / scale, 30, 8);
        cache.prepare(shape, scale, sigma, false, 0, 0);
        check("moved by half a pixel: another quarter, a miss", cache.find(MS) == null);

        // The offset only places the mask.
        rect(shape, 10, 20, 30, 8);
        cache.prepare(shape, scale, sigma, false, 6, 6);
        check("offset by whole pixels: a hit", cache.find(MS) != null);
        check("offset by whole pixels: the origin moves", cache.originX == originX + 6 && cache.originY == originY + 6);

        rect(shape, 10, 20, 31, 8);
        cache.prepare(shape, scale, sigma, false, 0, 0);
        check("another width: a miss", cache.find(MS) == null);
        rect(shape, 10, 20, 30, 8);
        cache.prepare(shape, scale, sigma * 2, false, 0, 0);
        check("another blur: a miss", cache.find(MS) == null);
        cache.prepare(shape, scale, sigma, true, 0, 0);
        check("another fill rule: a miss", cache.find(MS) == null);

        // Wide blurs are placed at whole pixels: half a pixel lands on the same mask.
        rect(shape, 10, 20, 30, 8);
        cache.prepare(shape, scale, 16, false, 0, 0);
        int[] wide = java.util.Arrays.copyOf(cache.key, cache.keyLength);
        rect(shape, 10, 20 + 0.45f / scale, 30, 8);
        cache.prepare(shape, scale, 16, false, 0, 0);
        check("a wide blur moved by under half a pixel: the same key", same(wide, cache));

        // Not cached: too long, too large, not finite.
        shape.reset();
        float[] pt = new float[2];
        for (int k = 0; k <= CanvasShadows.MAX_ELEMENTS; k++) {
            pt[0] = k;
            pt[1] = k % 2;
            shape.add(k == 0 ? CanvasShadows.MOVE : CanvasShadows.LINE, pt, 1);
        }
        check("a path past the element limit overflows", shape.overflow);
        check("and is not keyed", !cache.prepare(shape, scale, sigma, false, 0, 0));
        triangle(shape, 1000);
        check("a shape past the side limit is not keyed", !cache.prepare(shape, scale, sigma, false, 0, 0));
        rect(shape, 0, 0, 1000, 10);
        check("a rectangle past it, stretchable, is keyed", cache.prepare(shape, scale, sigma, false, 0, 0));
        rect(shape, Float.NaN, 0, 10, 10);
        check("a NaN shape is not keyed", !cache.prepare(shape, scale, sigma, false, 0, 0));
        rect(shape, 0, 0, 10, 10);
        check("an infinite blur is not keyed", !cache.prepare(shape, scale, Float.POSITIVE_INFINITY, false, 0, 0));

        // Eviction: the least recently drawn go past the entry limit.
        cache = new CanvasShadows();
        for (int k = 0; k < CanvasShadows.MAX_ENTRIES; k++) {
            triangle(shape, 10 + k);
            cache.prepare(shape, 1, 2, false, 0, 0);
            check("room for mask " + k, cache.admits(100, 0));
            cache.insert(k, 100, 0);
        }
        check("full", cache.size() == CanvasShadows.MAX_ENTRIES);
        // Mask 0 drawn again, later than the others.
        triangle(shape, 10);
        cache.prepare(shape, 1, 2, false, 0, 0);
        check("mask 0 hits", cache.find(10 * MS) != null);
        triangle(shape, 500);
        cache.prepare(shape, 1, 2, false, 0, 0);
        check("all in use: a new shape is refused", !cache.admits(100, 100 * MS));
        check("out of use: a new shape is admitted", cache.admits(100, 400 * MS));
        cache.insert("new", 100, 400 * MS);
        check("still at the limit", cache.size() == CanvasShadows.MAX_ENTRIES);
        triangle(shape, 11);
        cache.prepare(shape, 1, 2, false, 0, 0);
        check("the least recently drawn (mask 1) went", cache.find(400 * MS) == null);
        triangle(shape, 10);
        cache.prepare(shape, 1, 2, false, 0, 0);
        check("mask 0, drawn again, stays", cache.find(400 * MS) != null);

        // Only masks out of use make room: a mask drawn recently is kept even past the pixel limit.
        cache = new CanvasShadows();
        rect(shape, 0, 0, 10, 10);
        cache.prepare(shape, 1, 2, false, 0, 0);
        cache.insert("old", (int) (CanvasShadows.MAX_PIXELS / 2), 0);
        rect(shape, 0, 0, 20, 10);
        cache.prepare(shape, 1, 2, false, 0, 0);
        cache.insert("recent", (int) (CanvasShadows.MAX_PIXELS / 2), 300 * MS);
        check("half and half fill the pixels", cache.pixels() == CanvasShadows.MAX_PIXELS);
        check("a third needs the old one out of use: it is", cache.admits(10, 400 * MS));
        check("not if the old one is in use", !cache.admits(10, 100 * MS));
        check("nor if it needs the recent one too", !cache.admits((int) (CanvasShadows.MAX_PIXELS / 2) + 1, 400 * MS));
        cache.clear();
        check("cleared", cache.size() == 0 && cache.pixels() == 0);

        bands();
        shortening();
        splitSides();
        System.out.println("ok");
    }

    /** {@link CanvasShadows#shorten}: the same cases as Apple's `shortening_keeps_whole_pixels_and_the_far_ends_quarter`. */
    private static void shortening() {
        CanvasShadows c = new CanvasShadows();
        int min = 21 * 64;
        // 3.3 px over: 3 px go, 0.3 rounds to a quarter.
        check("3.3 px over", c.shorten(10, 10 + min + 3 * 64 + 19, min, 0, 4)
                && c.bandRemoved == 3 && c.bandLength == min + 16 && c.bandShift == 3 * 64 + 3);
        // A mask drawn 10/64 px short of the shadow: the far end lands within a step of its place.
        check("start's error counted", c.shorten(10, 10 + min + 3 * 64 + 19, min, 10, 4)
                && c.bandRemoved == 3 && c.bandLength == min + 32 && c.bandShift == 179);
        // 2.9 px over: rounds up to 3 whole pixels.
        check("2.9 px over", c.shorten(0, min + 2 * 64 + 58, min, 0, 4)
                && c.bandRemoved == 3 && c.bandLength == min && c.bandShift == 3 * 64 - 6);
        // An eighth rounds half to even: down from 0, up from 1 quarter.
        check("an eighth past 0 quarters", c.shorten(0, min + 64 + 8, min, 0, 4) && c.bandLength == min);
        check("an eighth past 1 quarter", c.shorten(0, min + 64 + 24, min, 0, 4) && c.bandLength == min + 32);
        // Whole pixels for wide blurs.
        check("whole pixels", c.shorten(0, min + 5 * 64 + 40, min, 0, 1)
                && c.bandRemoved == 6 && c.bandLength == min && c.bandShift == 5 * 64 + 40);
        // prepare counts the start's error: a rectangle whose shadow starts 0.15 px into a pixel (quarter 1, its
        // mask 0.1 px late, -6/64) keeps what shorten keeps for that error.
        CanvasShadows.Shape shape = new CanvasShadows.Shape();
        float pad = CanvasShadows.margin(2) - 1, length = 2 * pad + 1 + 3.3f;
        rect(shape, 0, 0.15f, 4, length);
        check("a late-starting rectangle is keyed", c.prepare(shape, 1, 2, false, 0, 0) && c.quarterY == 1);
        int kept = c.bandLength, removed = c.extraY;
        CanvasShadows d = new CanvasShadows();
        check("as shorten keeps for its error", d.shorten(0, Math.round(length * 64), (int) (2 * pad + 1) * 64, -6, 4)
                && d.bandLength == kept && d.bandRemoved == removed);
        // Less than a pixel over: kept as it is.
        check("under a pixel over", !c.shorten(0, min + 30, min, 0, 4));
        check("shorter than the minimum", !c.shorten(0, min - 1, min, 0, 4));
    }

    /**
     * A point partway along a straight side (where a path starts, as Core Graphics starts a rounded rectangle in the
     * middle of its right side) does not split the side's band: two heights share a key.
     */
    private static void splitSides() {
        CanvasShadows cache = new CanvasShadows();
        CanvasShadows.Shape shape = new CanvasShadows.Shape();
        midSideRoundRect(shape, 10, 20, 20, 100, 6);
        check("a rounded rectangle started mid-side is keyed", cache.prepare(shape, 1, 2, false, 0, 0));
        int[] key = java.util.Arrays.copyOf(cache.key, cache.keyLength);
        int row = cache.bandRow, extra = cache.extraY;
        check("its band is its whole side", row >= 0 && cache.bandEnd - cache.bandStart == (100 - 12) * 64);
        midSideRoundRect(shape, 10, 20, 20, 357, 6);
        cache.prepare(shape, 1, 2, false, 0, 0);
        check("started mid-side, another height: the same key", same(key, cache));
        check("started mid-side: 257 px more removed", cache.extraY == extra + 257 && cache.bandRow == row);

        // Two lines meeting in one along a side: still one band.
        shape.reset();
        add(shape, CanvasShadows.MOVE, 0, 0);
        add(shape, CanvasShadows.LINE, 40, 0);
        add(shape, CanvasShadows.LINE, 40, 120);
        add(shape, CanvasShadows.LINE, 40, 300);
        add(shape, CanvasShadows.LINE, 0, 300);
        shape.add(CanvasShadows.CLOSE, new float[2], 0);
        cache.prepare(shape, 1, 2, false, 0, 0);
        check("a vertex along a side: one band", cache.bandEnd - cache.bandStart == 300 * 64);
        // A curve touching the coordinate between two gaps splits them.
        shape.reset();
        add(shape, CanvasShadows.MOVE, 0, 0);
        add(shape, CanvasShadows.LINE, 40, 0);
        add(shape, CanvasShadows.LINE, 40, 120);
        cubic(shape, 40, 120, 40, 120, 40, 120);
        add(shape, CanvasShadows.LINE, 40, 300);
        add(shape, CanvasShadows.LINE, 0, 300);
        shape.add(CanvasShadows.CLOSE, new float[2], 0);
        cache.prepare(shape, 1, 2, false, 0, 0);
        check("a curve at a coordinate between gaps splits them", cache.bandEnd - cache.bandStart == 180 * 64);
        // Lines crossing one gap but not the next (another place) do not join.
        shape.reset();
        add(shape, CanvasShadows.MOVE, 0, 0);
        add(shape, CanvasShadows.LINE, 40, 0);
        add(shape, CanvasShadows.LINE, 40, 120);
        add(shape, CanvasShadows.LINE, 50, 120);
        add(shape, CanvasShadows.LINE, 50, 300);
        add(shape, CanvasShadows.LINE, 0, 300);
        shape.add(CanvasShadows.CLOSE, new float[2], 0);
        cache.prepare(shape, 1, 2, false, 0, 0);
        check("a step in a side ends the band", cache.bandEnd - cache.bandStart == 180 * 64);
    }

    /** A rounded rectangle started in the middle of its right side, as Core Graphics builds one. */
    private static void midSideRoundRect(CanvasShadows.Shape shape, float x, float y, float w, float h, float r) {
        float k = 0.5523f * r;
        shape.reset();
        add(shape, CanvasShadows.MOVE, x + w, y + h / 2);
        add(shape, CanvasShadows.LINE, x + w, y + h - r);
        cubic(shape, x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
        add(shape, CanvasShadows.LINE, x + r, y + h);
        cubic(shape, x + r - k, y + h, x, y + h - r + k, x, y + h - r);
        add(shape, CanvasShadows.LINE, x, y + r);
        cubic(shape, x, y + r - k, x + r - k, y, x + r, y);
        add(shape, CanvasShadows.LINE, x + w - r, y);
        cubic(shape, x + w - r + k, y, x + w, y + r - k, x + w, y + r);
        shape.add(CanvasShadows.CLOSE, new float[2], 0);
    }

    /** Stretchable bands: notes of one width, corners and blur share a mask whatever their height. */
    private static void bands() {
        CanvasShadows cache = new CanvasShadows();
        CanvasShadows.Shape shape = new CanvasShadows.Shape();
        float scale = 2, sigma = 8; // pad 25, a band of 51 px at least.
        roundRect(shape, 10, 20, 16, 40, 4);
        check("a rounded rectangle is keyed", cache.prepare(shape, scale, sigma, false, 0, 0));
        int[] short_ = java.util.Arrays.copyOf(cache.key, cache.keyLength);
        int extra = cache.extraY, row = cache.bandRow, height = cache.maskHeight;
        // Between its corners: 80 - 16 = 64 px, 13 removed.
        check("its sides' band is shrunk by 13 px", extra == 13);
        check("16 px across: no band to shrink", cache.extraX == 0 && cache.bandColumn == -1);
        check("the repeated row is the band's middle", row == 26 + 8 + 51 / 2);
        check("the mask holds the shrunk shape", height == (int) Math.ceil(80 - 13 + 2 * 26 + 1));

        roundRect(shape, 10, 20, 16, 300, 4);
        cache.prepare(shape, scale, sigma, false, 0, 0);
        check("a taller note: the same key", same(short_, cache));
        check("a taller note: 520 px more removed", cache.extraY == extra + 520);
        check("a taller note: the same row and mask", cache.bandRow == row && cache.maskHeight == height);
        check("far past the side limit and still keyed", cache.prepare(shape, 10, sigma, false, 0, 0));

        roundRect(shape, 10, 20, 16, 40.125f, 4);
        cache.prepare(shape, scale, sigma, false, 0, 0);
        check("a quarter pixel longer: another key (the far edge keeps its phase)", !same(short_, cache));
        roundRect(shape, 10, 20, 16, 40.02f, 4);
        cache.prepare(shape, scale, sigma, false, 0, 0);
        check("a twenty-fifth of a pixel longer: the same key", same(short_, cache));

        roundRect(shape, 10, 20, 17, 40, 4);
        cache.prepare(shape, scale, sigma, false, 0, 0);
        check("another width: another key", !same(short_, cache));

        // Notes wide and tall: nine slices, both bands shrunk.
        roundRect(shape, 0, 0, 100, 100, 6);
        cache.prepare(shape, scale, sigma, false, 0, 0);
        check("wide and tall: both bands", cache.extraX > 0 && cache.extraY > 0);
        int[] square = java.util.Arrays.copyOf(cache.key, cache.keyLength);
        roundRect(shape, 0, 0, 130, 170, 6);
        cache.prepare(shape, scale, sigma, false, 0, 0);
        check("wider and taller: the same key", same(square, cache));

        // No band where curves or slanted lines cross.
        triangle(shape, 200);
        cache.prepare(shape, scale, sigma, false, 0, 0);
        check("a triangle has no band down", cache.extraY == 0 && cache.bandRow == -1);
        circle(shape, 100);
        cache.prepare(shape, scale, sigma, false, 0, 0);
        check("a circle has no bands", cache.extraX == 0 && cache.extraY == 0);
        // A slanted line across part of the band blocks only what it spans: here the whole height.
        shape.reset();
        add(shape, CanvasShadows.MOVE, 0, 0);
        add(shape, CanvasShadows.LINE, 20, 0);
        add(shape, CanvasShadows.LINE, 20, 200);
        add(shape, CanvasShadows.LINE, 0, 190);
        shape.add(CanvasShadows.CLOSE, new float[2], 0);
        cache.prepare(shape, scale, sigma, false, 0, 0);
        check("straight sides from 0 to 190: a band there", cache.extraY > 0);
        int bandOf190 = cache.extraY;
        shape.reset();
        add(shape, CanvasShadows.MOVE, 0, 0);
        add(shape, CanvasShadows.LINE, 20, 0);
        add(shape, CanvasShadows.LINE, 20, 200);
        add(shape, CanvasShadows.LINE, 1, 190);
        shape.add(CanvasShadows.CLOSE, new float[2], 0);
        cache.prepare(shape, scale, sigma, false, 0, 0);
        check("a closing line not quite vertical blocks the band", cache.extraY == 0 && bandOf190 > 0);
    }

    /** A rectangle in view space, as the painter keeps `fillRect`'s. */
    private static void rect(CanvasShadows.Shape shape, float x, float y, float w, float h) {
        shape.reset();
        float[] pt = new float[2];
        float[] corners = {x, y, x + w, y, x + w, y + h, x, y + h};
        for (int k = 0; k < 4; k++) {
            pt[0] = corners[2 * k];
            pt[1] = corners[2 * k + 1];
            shape.add(k == 0 ? CanvasShadows.MOVE : CanvasShadows.LINE, pt, 1);
        }
        shape.add(CanvasShadows.CLOSE, pt, 0);
    }

    private static void triangle(CanvasShadows.Shape shape, float w) {
        shape.reset();
        add(shape, CanvasShadows.MOVE, 0, 0);
        add(shape, CanvasShadows.LINE, w, 10);
        add(shape, CanvasShadows.LINE, 0, 20 + w / 10);
        shape.add(CanvasShadows.CLOSE, new float[2], 0);
    }

    /** A rounded rectangle as the painter builds `roundRect`'s: lines, and a cubic per corner. */
    private static void roundRect(CanvasShadows.Shape shape, float x, float y, float w, float h, float r) {
        float k = 0.5523f * r;
        shape.reset();
        add(shape, CanvasShadows.MOVE, x + r, y);
        add(shape, CanvasShadows.LINE, x + w - r, y);
        cubic(shape, x + w - r + k, y, x + w, y + r - k, x + w, y + r);
        add(shape, CanvasShadows.LINE, x + w, y + h - r);
        cubic(shape, x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
        add(shape, CanvasShadows.LINE, x + r, y + h);
        cubic(shape, x + r - k, y + h, x, y + h - r + k, x, y + h - r);
        add(shape, CanvasShadows.LINE, x, y + r);
        cubic(shape, x, y + r - k, x + r - k, y, x + r, y);
        shape.add(CanvasShadows.CLOSE, new float[2], 0);
        add(shape, CanvasShadows.MOVE, x, y);
    }

    private static void circle(CanvasShadows.Shape shape, float d) {
        float r = d / 2, k = 0.5523f * r;
        shape.reset();
        add(shape, CanvasShadows.MOVE, r, 0);
        cubic(shape, r + k, 0, d, r - k, d, r);
        cubic(shape, d, r + k, r + k, d, r, d);
        cubic(shape, r - k, d, 0, r + k, 0, r);
        cubic(shape, 0, r - k, r - k, 0, r, 0);
        shape.add(CanvasShadows.CLOSE, new float[2], 0);
    }

    private static void add(CanvasShadows.Shape shape, int verb, float x, float y) {
        shape.add(verb, new float[] {x, y}, 1);
    }

    private static void cubic(CanvasShadows.Shape shape, float a, float b, float c, float d, float e, float f) {
        shape.add(CanvasShadows.CUBIC, new float[] {a, b, c, d, e, f}, 3);
    }

    private static boolean same(int[] key, CanvasShadows cache) {
        return java.util.Arrays.equals(key, java.util.Arrays.copyOf(cache.key, cache.keyLength));
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }
}
