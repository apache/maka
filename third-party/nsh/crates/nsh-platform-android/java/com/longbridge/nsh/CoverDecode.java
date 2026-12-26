package com.longbridge.nsh;

/**
 * The size a covering image decodes at. A view that an image covers ({@code objectFit: cover}) shows it scaled until
 * it fills both of the view's sides, so an image of another shape than the view (a tall screenshot in a wide card)
 * needs a longer side past the view's own to stay sharp. So does one stretched to both sides ({@code fill}).
 */
final class CoverDecode {
    /** The longest side and the decoded size a covering decode grows to. */
    static final int MAX_SIDE = 8192;
    static final long MAX_BYTES = 64L << 20;

    /**
     * In place of a covering view's width: the image does not fill its view and keeps its power-of-two sample's size,
     * as one that can be zoomed in, which shows the pixels past its view's.
     */
    static final int SAMPLED = -1;

    private CoverDecode() {}

    /** Whether an image with {@code resizeMode} (`ImageBox`'s) reaches both sides of its view: 0 cover, 2 stretch. */
    static boolean fills(int resizeMode) {
        return resizeMode == 0 || resizeMode == 2;
    }

    /**
     * The longer side to decode a {@code width} × {@code height} image at, for a view {@code maxPx} long on its
     * longer side that is {@code coverWidth} × {@code coverHeight} pixels when the image covers it (both 0: it does
     * not, and the side is {@code maxPx}). Never below {@code maxPx}; at most {@link #MAX_SIDE} past it.
     */
    static int side(int maxPx, int coverWidth, int coverHeight, int width, int height) {
        if (maxPx <= 0 || coverWidth <= 0 || coverHeight <= 0 || width <= 0 || height <= 0) return maxPx;
        double fill = Math.max((double) coverWidth / width, (double) coverHeight / height);
        double side = Math.ceil(Math.max(width, height) * fill);
        return Math.max(maxPx, (int) Math.min(side, MAX_SIDE));
    }

    /**
     * The power-of-two sample size that keeps a {@code width} × {@code height} image at least {@link #side} long. A
     * covering decode, which can ask for more than the view's side, also stays within {@link #MAX_SIDE} and
     * {@link #MAX_BYTES} (ARGB_8888).
     */
    static int sample(int width, int height, int maxPx, int coverWidth, int coverHeight) {
        int side = side(maxPx, coverWidth, coverHeight, width, height);
        int longest = Math.max(width, height);
        int sample = 1;
        // Power-of-two downsampling while the result stays at least `side`.
        while (side > 0 && longest / (sample * 2) >= side) sample *= 2;
        if (side > maxPx) {
            while (longest / sample > MAX_SIDE || (long) (width / sample) * (height / sample) * 4 > MAX_BYTES) {
                sample *= 2;
            }
        }
        return sample;
    }

    /**
     * The exact size to decode a {@code width} × {@code height} image at: its longer side {@link #side} (never past
     * the image's own), within {@link #MAX_BYTES} (ARGB_8888). Null for an image decoded at its own size
     * ({@code maxPx} 0) or {@link #SAMPLED}. Power-of-two sampling alone ({@link #sample}) leaves a decode up to twice as large on each
     * side as its view needs.
     */
    static int[] size(int width, int height, int maxPx, int coverWidth, int coverHeight) {
        if (maxPx <= 0 || coverWidth == SAMPLED || width <= 0 || height <= 0) return null;
        int side = side(maxPx, coverWidth, coverHeight, width, height);
        double f = Math.min(1.0, (double) side / Math.max(width, height));
        double bytes = width * f * (height * f) * 4;
        if (bytes > MAX_BYTES) f *= Math.sqrt(MAX_BYTES / bytes);
        int w = Math.max(1, (int) Math.round(width * f)), h = Math.max(1, (int) Math.round(height * f));
        // Rounding up can pass the byte limit by a row or a column.
        while ((long) w * h * 4 > MAX_BYTES) {
            if (w >= h) w--;
            else h--;
        }
        return new int[] {w, h};
    }
}
