package com.longbridge.nsh;

/**
 * `objectFit: none` and `scale-down` use source natural points (declared size, SVG points, or source pixels over
 * the file name's density) and place that rect by `objectPosition` on any screen density. Plain JDK, like
 * {@link DecorationDashesTest}.
 */
public final class ImageNaturalFitTest {
    public static void main(String[] args) {
        float[] n = new float[2];

        // A 60x40 source bitmap on a 3x screen is 60x40 points, never divided by screen density.
        ImageFit.naturalPoints(60, 40, false, 0, 0, 0, 0, 1f, n);
        pt("data/bitmap 1x", n[0], n[1], 60, 40);

        // File-name density @3x divides source pixels by 3 (not screen density again).
        ImageFit.naturalPoints(240, 150, false, 0, 0, 0, 0, 3f, n);
        pt("@3x file pixels / 3", n[0], n[1], 80, 50);
        // Invalid density falls back to 1x.
        ImageFit.naturalPoints(60, 40, false, 0, 0, 0, 0, Float.NaN, n);
        pt("NaN density -> 1", n[0], n[1], 60, 40);

        // Declared source size wins over SVG and bitmap sizes.
        ImageFit.naturalPoints(900, 600, false, 0, 0, 120, 45, 3f, n);
        pt("declared size beats bitmap", n[0], n[1], 120, 45);
        // Non-positive or infinite declared size is ignored.
        ImageFit.naturalPoints(60, 40, false, 0, 0, 0, 50, 1f, n);
        pt("zero declared width ignored", n[0], n[1], 60, 40);
        ImageFit.naturalPoints(60, 40, false, 0, 0, 50, Float.POSITIVE_INFINITY, 1f, n);
        pt("infinite declared height ignored", n[0], n[1], 60, 40);

        // SVG natural size is its own points regardless of decoded raster pixels.
        ImageFit.naturalPoints(120, 60, true, 40.5f, 20.25f, 0, 0, 1f, n);
        pt("SVG intrinsic points", n[0], n[1], 40.5f, 20.25f);
        ImageFit.naturalPoints(240, 120, true, 80, 40, 30, 15, 1f, n);
        pt("SVG declared size wins", n[0], n[1], 30, 15);

        // Pre-downsample source pixels (9000x40 decoded to 4500x20 raster) still give 9000x40 pt.
        ImageFit.naturalPoints(9000, 40, false, 0, 0, 0, 0, 1f, n);
        pt("pre-downsample source size", n[0], n[1], 9000, 40);

        float[] r = new float[4];
        // 3x screen: view 178x98 pt -> 534x294 px, natural 60x40 pt -> 180x120 px centered.
        ImageFit.fitDest(534, 294, 60, 40, 60, 40, 3f, 3, 0.5f, 0.5f, 2 | (2 << 2), r);
        // flags 2|2<<2 means fraction of free space with value=0.5 -> center.
        rect("3x none centered", r, 177, 87, 180, 120);

        // Same geometry on a 2x screen: natural rect is 120x80 px in a 356x196 px view.
        ImageFit.fitDest(356, 196, 60, 40, 60, 40, 2f, 3, 0.5f, 0.5f, 2 | (2 << 2), r);
        rect("2x none centered", r, 118, 58, 120, 80);

        // none left top (flags 0): overflow or fit sits at 0,0.
        ImageFit.fitDest(534, 294, 60, 40, 60, 40, 3f, 3, 0, 0, 0, r);
        rect("none left top", r, 0, 0, 180, 120);

        // objectPosition px from end edge (flags 1 = from end, value in px): x=200px from right -> dx = vw - dw - 200.
        ImageFit.fitDest(534, 294, 60, 40, 60, 40, 3f, 3, 200, 20, 1 | (1 << 2), r);
        rect("objectPosition end px", r, 534 - 180 - 200, 294 - 120 - 20, 180, 120);

        // scale-down of small natural image does not upscale: 60x40 pt on 2x screen stays 120x80 px.
        ImageFit.fitDest(356, 196, 60, 40, 60, 40, 2f, 4, 0.5f, 0.5f, 2 | (2 << 2), r);
        rect("scale-down small unscaled", r, 118, 58, 120, 80);

        // scale-down of large natural source (300x180 pt on 3x -> 900x540 px) inside 534x294 px box -> contain.
        ImageFit.fitDest(534, 294, 150, 90, 300, 180, 3f, 4, 0.5f, 0.5f, 2 | (2 << 2), r);
        // Recompute expected width for 300x180 in 534x294: contain scale min(534/900=0.5933, 294/540=0.5444)=0.5444 -> 490x294.
        ImageFit.fitDest(534, 294, 150, 90, 300, 180, 3f, 4, 0.5f, 0.5f, 2 | (2 << 2), r);
        float expScale = Math.min(1f, Math.min(534f / 900f, 294f / 540f));
        rect("scale-down contain exact", r, (534f - 900f * expScale) / 2f, (294f - 540f * expScale) / 2f, 900f * expScale, 540f * expScale);

        // Downsampled 1200x600 natural in 90x120pt (270x360px on 3x) box -> 90x45pt = 270x135px.
        ImageFit.fitDest(270, 360, 300, 150, 1200, 600, 3f, 4, 0.5f, 0.5f, 2 | (2 << 2), r);
        rect("scale-down 1200x600 natural in 90x120pt", r, 0, (360f - 135f) / 2f, 270, 135);

        // 9000x40 downsampled to raster 4500x20: source stripe x=50..70 sits at raster x=25..35 and maps to
        // 50*density px offset and 20*density px width via matrix scale destW/bw.
        ImageFit.fitDest(480, 240, 4500, 20, 9000, 40, 3f, 3, 0, 0, 0, r);
        rect("downsampled none rect 9000x40pt", r, 0, 0, 27000, 120);
        float stripeX = r[0] + 25f * (r[2] / 4500f);
        float stripeW = 10f * (r[2] / 4500f);
        check("stripe mapped to 150px offset, 60px width", Math.abs(stripeX - 150f) < 1e-3f && Math.abs(stripeW - 60f) < 1e-3f);

        // fill and cover/contain behavior unchanged.
        ImageFit.fitDest(400, 200, 100, 50, 100, 50, 2f, 2, 0, 0, 0, r);
        rect("fill", r, 0, 0, 400, 200);
        ImageFit.fitDest(400, 200, 100, 50, 100, 50, 2f, 1, 0.5f, 0.5f, 2 | (2 << 2), r);
        rect("contain", r, 0, 0, 400, 200);
        ImageFit.fitDest(400, 200, 100, 100, 100, 100, 2f, 0, 0.5f, 0.5f, 2 | (2 << 2), r);
        rect("cover", r, 0, -100, 400, 400);

        System.out.println("ImageNaturalFitTest: ok");
    }

    private static void pt(String what, float w, float h, float ew, float eh) {
        check(what + " got " + w + "x" + h + " expected " + ew + "x" + eh, Math.abs(w - ew) < 1e-3f && Math.abs(h - eh) < 1e-3f);
    }

    private static void rect(String what, float[] r, float x, float y, float w, float h) {
        check(what + " got (" + r[0] + "," + r[1] + "," + r[2] + "," + r[3] + ") expected (" + x + "," + y + "," + w + "," + h + ")",
                Math.abs(r[0] - x) < 0.05f && Math.abs(r[1] - y) < 0.05f && Math.abs(r[2] - w) < 0.05f && Math.abs(r[3] - h) < 0.05f);
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }
}
