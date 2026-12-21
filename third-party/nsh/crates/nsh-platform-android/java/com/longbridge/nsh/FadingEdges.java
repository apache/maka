package com.longbridge.nsh;

/**
 * `fadingEdgeLength`: how far and how strongly a scroll view's content fades at each end of its axis, the core's
 * {@code nsh_core::scroll::fading_edges}, so the fade looks as it does on the other platforms. Plain arithmetic,
 * apart from the views, so the JDK tests can run it.
 *
 * <p>The platform's own fading edges cannot draw it: they keep the content clear at the edge and shorten the fade
 * as it weakens, have one length for both ends, and start at the paddings that hold `contentInset`.
 */
final class FadingEdges {
    /** Indexes into the array {@link #edges} fills. */
    static final int START_LENGTH = 0, START_STRENGTH = 1, END_LENGTH = 2, END_STRENGTH = 3;

    private FadingEdges() {}

    /** How strongly the content fades at an edge {@code length} long, {@code beyond} of it lying past the edge. */
    static float strength(float length, float beyond) {
        if (!(length > 0)) return 0;
        return Math.max(0, Math.min(1, beyond / length));
    }

    /**
     * Fills {@code out} with the fades at the start (top / left) and the end (bottom / right) of a view {@code
     * viewport} long along its axis, scrolled to {@code offset} of {@code range} (the furthest it scrolls; an
     * overscroll counts as nothing beyond that end). A length is held to half the viewport, so the fades never
     * overlap. All lengths in the same unit.
     */
    static void edges(float start, float end, float viewport, float range, float offset, float[] out) {
        float half = Math.max(0, viewport / 2);
        float max = Math.max(0, range);
        float before = Math.max(0, Math.min(max, offset));
        float after = Math.max(0, Math.min(max, max - offset));
        float startLength = Math.min(half, Math.max(0, start)), endLength = Math.min(half, Math.max(0, end));
        out[START_LENGTH] = startLength;
        out[START_STRENGTH] = strength(startLength, before);
        out[END_LENGTH] = endLength;
        out[END_STRENGTH] = strength(endLength, after);
    }

    /** Whether the fade at index {@code at} ({@link #START_LENGTH} or {@link #END_LENGTH}) draws anything. */
    static boolean visible(float[] edges, int at) {
        return edges[at] > 0 && edges[at + 1] > 0;
    }
}
