package com.longbridge.nsh;

/**
 * The numbers and colors one layout animation or style transition moves from where they are to where they go. Its
 * {@code ValueAnimator} asks it for its progress ({@link AnimatorTween}) and then reads them. A spring that interrupts
 * a spring takes over the speed of each ({@link #takeOver}), so a panel sent back halfway slows down and turns instead
 * of stopping dead, as {@code nsh_core::transition} has it on the desktops.
 */
class Tween {
    /** An easing curve: how far along the way it is at a fraction of the time. */
    interface Curve {
        float at(float fraction);
    }

    /** The longest a spring that takes over starts ahead (ms): a frame at 60 Hz. */
    private static final float FRAME = 1000f / 60;
    private static final float[] NO_NUMBERS = {};
    private static final int[] NO_COLORS = {};

    private final float[] from, to;
    private final int[] fromColors, toColors;
    /** What moves it: a curve, or a spring. */
    private final Curve curve;
    private final Spring spring;
    /**
     * The speeds (per ms) it took over: of its numbers, then of each color's alpha and premultiplied red, green and
     * blue. {@code null}: from rest.
     */
    private float[] speeds;
    /** Where a spring that took over started: it is that long after the last frame of what it replaced. */
    private float start;
    /** Of the last frame: how far into the spring (ms), and how long after the one before. */
    private float elapsed, step;
    /** {@code ValueAnimator.start} has asked for its start, which it does before the first frame. */
    private boolean started;
    private float progress;

    /** On {@code spring}, or on {@code curve} when that is {@code null}. */
    Tween(Curve curve, Spring spring, float[] from, float[] to, int[] fromColors, int[] toColors) {
        this.curve = curve;
        this.spring = spring;
        this.from = from != null ? from : NO_NUMBERS;
        this.to = to != null ? to : NO_NUMBERS;
        this.fromColors = fromColors != null ? fromColors : NO_COLORS;
        this.toColors = toColors != null ? toColors : NO_COLORS;
    }

    /**
     * It replaces {@code old} (or nothing) on its way, before its first frame: on a spring that interrupts a spring, its
     * numbers go on from {@code old}'s last frame at the speeds they had there. Anything else starts from rest: a curve
     * has no speed to start with, and after a delay the numbers have stood still.
     */
    void takeOver(Tween old, boolean delayed) {
        if (old == null || delayed || spring == null || old.spring == null) return;
        int numbers = from.length, colors = fromColors.length * 4;
        float[] speeds = new float[numbers + colors];
        boolean moving = false;
        // One that has not moved yet is at rest, though a fitted spring does not leave so.
        if (old.elapsed <= 0 && old.speeds == null) return;
        float rate = old.spring.progressRate(old.speeds != null), carryRate = old.spring.carryRate();
        for (int i = 0; i < numbers && i < old.from.length; i++) {
            speeds[i] = old.speed(old.to[i] - old.from[i], i, rate, carryRate);
            moving |= speeds[i] != 0;
        }
        // A color's progress stays between its ends, where it stands still.
        float colorRate = old.progress > 1 ? 0 : rate;
        for (int i = 0; i < colors && i < old.fromColors.length * 4; i++) {
            float way = part(old.toColors[i >> 2], i & 3) - part(old.fromColors[i >> 2], i & 3);
            speeds[numbers + i] = old.speed(way, old.from.length + i, colorRate, carryRate);
            moving |= speeds[numbers + i] != 0;
        }
        if (!moving) return;
        this.speeds = speeds;
        start = elapsed = step = Math.min(old.step, FRAME);
    }

    /**
     * This move of a view's sides (left, top, right, bottom), for a view that takes its place on the way
     * (`MountItem::FrameFrom`): as far from where that one goes as {@link #carry} says, and as fast.
     */
    Tween carried(int side, float[] rates) {
        float[] way = new float[4];
        for (int i = 0; i < 4; i++) way[i] = from[i] - to[i];
        Tween t = new Tween(curve, spring, carry(way, side, rates), new float[4], null, null);
        if (speeds != null) t.speeds = carry(speeds, side, rates);
        t.start = start;
        t.elapsed = elapsed;
        t.step = step;
        t.started = started;
        t.progress = progress;
        return t;
    }

    /**
     * What {@code sides} (how far each side of a frame is from where it goes, or its speed) is for the view that takes
     * its place: each of its place and size by the same one times its rate, or all by the width ({@code side} 1) or the
     * height (2) alone.
     */
    static float[] carry(float[] sides, int side, float[] rates) {
        float width = sides[2] - sides[0], height = sides[3] - sides[1];
        float x = rates[0] * (side == 0 ? sides[0] : side == 1 ? width : height);
        float y = rates[1] * (side == 0 ? sides[1] : side == 1 ? width : height);
        float w = rates[2] * (side == 2 ? height : width);
        float h = rates[3] * (side == 1 ? width : height);
        return new float[] {x, y, x + w, y + h};
    }

    /** Where number {@code i} goes. */
    float target(int i) {
        return to[i];
    }

    private float speed(float way, int channel, float rate, float carryRate) {
        // One that is where it goes stays there.
        if (way == 0) return 0;
        float speed = way * rate + (speeds != null ? speeds[channel] * carryRate : 0);
        return speed - speed == 0 ? speed : 0;
    }

    /** A frame of the animator, {@code fraction} of its duration in. */
    public float getInterpolation(float fraction) {
        if (spring == null) return progress = curve.at(fraction);
        // Until the first frame, one that took over is still where it did.
        float now = fraction >= 1 ? spring.duration : speeds != null && !started ? 0 : start + Math.max(fraction, 0) * spring.duration;
        started = true;
        if (now > elapsed) {
            step = now - elapsed;
            elapsed = now;
        }
        spring.step(now);
        return progress = spring.progress(speeds != null);
    }

    /** How far the speed it took over has carried a number or a color's part that goes {@code way}. */
    private float carried(float way, int channel) {
        return speeds == null || way == 0 ? 0 : speeds[channel] * spring.carry();
    }

    /** Number {@code i} on this frame. */
    float value(int i) {
        float way = to[i] - from[i];
        return from[i] + way * progress + carried(way, i);
    }

    /**
     * Color {@code i} on this frame, interpolated in premultiplied ARGB, as CSS and the core's {@code Mix::color} do, so
     * that transparent ends do not pass through black. The progress is clamped: an overshooting easing (a bouncy
     * spring's projection) must not carry a channel past its ends, where the packed byte would wrap into a garbage color
     * for a frame.
     */
    int color(int i) {
        int a = fromColors[i], b = toColors[i];
        if (a == b) return a;
        float t = Math.max(0f, Math.min(1f, progress));
        int channel = from.length + i * 4;
        float alpha = part(a, b, t, 0, channel);
        int out = Math.round(Math.max(0, Math.min(255, alpha))) << 24;
        if (alpha <= 0) return out;
        for (int p = 1; p < 4; p++) {
            out |= Math.round(Math.max(0, Math.min(255, part(a, b, t, p, channel + p) / alpha))) << (24 - 8 * p);
        }
        return out;
    }

    private float part(int a, int b, float t, int part, int channel) {
        float x = part(a, part), way = part(b, part) - x;
        return x + way * t + carried(way, channel);
    }

    /** A color's alpha (0), or its red, green or blue (1 to 3) premultiplied by it. */
    private static float part(int color, int part) {
        float alpha = color >>> 24;
        return part == 0 ? alpha : ((color >>> (24 - 8 * part)) & 0xff) * alpha;
    }
}
