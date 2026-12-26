package com.longbridge.nsh;

/**
 * A view's bound look properties (alpha through the skew, by their codes in `animation.rs`) as the animator
 * last sent them. The animator sends a value only when it changes (or its view is bound again or restyled), so
 * whatever else writes a view's look from its style (a transition's or keyframes' frames, a layout animation, a cell
 * mirrored by the list it moved into) puts the bound ones back over it from here: a bound value shows over the
 * view's own style motion, as an inline style does over CSS animations on the web. The values are the animator's,
 * before mirroring and density: the caller turns them into view properties as {@code Mounter.animated} does.
 *
 * <p>No Android types: the JDK tests run it.
 */
final class BoundLook {
    /** The last property code of a view's look (`animation.rs`). */
    static final int LAST = 13;

    /** Which properties are bound (bit per code). */
    int bound;
    /** Which of them came while the view was out of sight and are not set on it yet ({@code Mounter.held}). */
    int held;
    final float[] values = new float[LAST + 1];

    /** Property {@code prop} is bound to {@code value} now. */
    void put(int prop, float value) {
        // A uniform scale (3) sets both axes: it replaces the single axes before it.
        if (prop == 3) {
            bound &= ~((1 << 4) | (1 << 5));
            held &= ~((1 << 4) | (1 << 5));
        }
        values[prop] = value;
        bound |= 1 << prop;
    }

    boolean has(int prop) {
        return (bound & (1 << prop)) != 0;
    }

    /** The alpha, given the style's. */
    float alpha(float rest) {
        return has(0) ? Math.max(0, Math.min(1, values[0])) : rest;
    }

    /** Translation x (dp, before mirroring), given the style's. */
    float translationX(float rest) {
        return has(1) ? values[1] : rest;
    }

    /** Scale x (before mirroring) or y, given the style's: the axis's own value, else a uniform scale. */
    float scaleX(float rest) {
        return has(4) ? values[4] : has(3) ? values[3] : rest;
    }

    float scaleY(float rest) {
        return has(5) ? values[5] : has(3) ? values[3] : rest;
    }

    /** Rotation about z, x or y (degrees, before mirroring), given the style's. */
    float rotation(float rest) {
        return has(6) ? values[6] : rest;
    }

    float rotationX(float rest) {
        return has(8) ? values[8] : rest;
    }

    float rotationY(float rest) {
        return has(9) ? values[9] : rest;
    }

    /** The perspective term (`-1 / distance`, 0 for none), given the style's. */
    float perspective(float rest) {
        return has(10) ? values[10] : rest;
    }

    /** The skew ({@code Skew.java}), given the style's. */
    float skew(float rest) {
        return has(13) ? values[13] : rest;
    }

    /** The fill (ARGB), given the style's. */
    int fill(int rest) {
        return has(7) ? Float.floatToRawIntBits(values[7]) : rest;
    }

    /** A border side's color (ARGB), given the style's: a bound border color is every side's. */
    int border(int rest) {
        return has(11) ? Float.floatToRawIntBits(values[11]) : rest;
    }
}
