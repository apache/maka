package com.longbridge.nsh;

/**
 * The destination rectangle of an image's `objectFit` in the view's pixels. Pure float math on a class that
 * loads without Android framework classes, so {@code ImageNaturalFitTest} runs on a plain JDK.
 */
final class ImageFit {
    private ImageFit() {}

    /**
     * Where content starts along one axis, {@code free} pixels being the view's size less the content's (negative
     * when it overflows): {@code value} from the start or end edge ({@code flags} bit 1), in pixels or ({@code
     * flags} bit 2) as a fraction of the free space, as CSS's {@code object-position} places it.
     */
    static float place(float free, float value, int flags) {
        float d = (flags & 2) != 0 ? value * free : value;
        return (flags & 1) != 0 ? free - d : d;
    }

    /**
     * Natural size in points, as macOS and iOS compute it for `objectFit`: the source's declared `size` when both
     * sides are positive and finite, else an SVG's own points, else the source's pixel size (before downsampling)
     * over its file name's density. Never divided by the screen's density.
     */
    static void naturalPoints(float srcW, float srcH, boolean vector, float intrinsicW, float intrinsicH,
            float declW, float declH, float fileDensity, float[] out) {
        if (declW > 0f && declH > 0f && Float.isFinite(declW) && Float.isFinite(declH)) {
            out[0] = declW;
            out[1] = declH;
            return;
        }
        if (vector) {
            out[0] = intrinsicW > 0f ? intrinsicW : srcW;
            out[1] = intrinsicH > 0f ? intrinsicH : srcH;
            return;
        }
        float d = fileDensity > 0f && Float.isFinite(fileDensity) ? fileDensity : 1f;
        out[0] = srcW / d;
        out[1] = srcH / d;
    }

    /**
     * The image's destination rectangle in the view's physical pixels, written into {@code out} as
     * `[x, y, w, h]`. `natWPt`/`natHPt` are the source's natural size in points; `bw`/`bh` are the decoded
     * raster's pixels. Mirrors `ResizeMode::fit` for `none` (mode 3) and `scale-down` (mode 4).
     */
    static void fitDest(float vw, float vh, float bw, float bh, float natWPt, float natHPt, float screenDensity,
            int mode, float posX, float posY, int posFlags, float[] out) {
        bw = Math.max(1f, bw);
        bh = Math.max(1f, bh);
        if (mode == 2) {
            out[0] = 0f;
            out[1] = 0f;
            out[2] = vw;
            out[3] = vh;
            return;
        }
        float dw, dh;
        if (mode == 3 || mode == 4) {
            float nw = natWPt * screenDensity, nh = natHPt * screenDensity;
            if (!(nw > 0f && nh > 0f) || !Float.isFinite(nw) || !Float.isFinite(nh)) {
                out[0] = 0f;
                out[1] = 0f;
                out[2] = vw;
                out[3] = vh;
                return;
            }
            if (mode == 4) {
                float fit = Math.min(1f, Math.min(vw / nw, vh / nh));
                dw = nw * fit;
                dh = nh * fit;
            } else {
                dw = nw;
                dh = nh;
            }
        } else {
            float scale = mode == 1 ? Math.min(vw / bw, vh / bh) : Math.max(vw / bw, vh / bh);
            dw = bw * scale;
            dh = bh * scale;
        }
        out[0] = place(vw - dw, posX, posFlags);
        out[1] = place(vh - dh, posY, posFlags >> 2);
        out[2] = dw;
        out[3] = dh;
    }
}
