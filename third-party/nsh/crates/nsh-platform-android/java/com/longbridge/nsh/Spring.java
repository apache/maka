package com.longbridge.nsh;

/**
 * A damped spring between 0 and 1, by its closed form: {@code nsh_core}'s {@code Spring::progress} and
 * {@code spring_carry}. {@link #step} puts it at a time, which costs one set of exponentials whatever is read then.
 */
final class Spring {
    /** How close to 1 a damping ratio is taken as critical, where the other forms divide by almost 0. */
    private static final double CRITICAL = 1e-3;

    /** The damping ratio, and the natural angular frequency per ms. */
    private final double zeta, omega;
    /** How fast it leaves, per ms, when nothing moved before it. */
    private final double leaves;
    /** How long it runs (ms): it is at 1 from then on. */
    final float duration;
    /** Of the time {@link #step} put it at: how far it is, released at rest, and what a unit of speed adds. */
    private double progress, carry;

    private Spring(double zeta, double omega, double leaves, float duration) {
        this.zeta = zeta;
        this.omega = omega;
        this.leaves = leaves;
        this.duration = duration;
    }

    /** The spring of a stiffness, damping and mass, which settles in {@code duration} ms. */
    static Spring physical(float stiffness, float damping, float mass, float duration) {
        double k = stiffness, m = mass;
        return new Spring(damping / (2 * Math.sqrt(k * m)), Math.sqrt(k / m) / 1000, 0, duration);
    }

    /**
     * React Native's spring interpolator, {@code 1 - 2^(-10 x) cos(2 π x / damping)} over {@code duration} ms: an
     * oscillator that does not leave at rest, unless it goes on from something that moved.
     */
    static Spring fitted(float damping, float duration) {
        double decay = 10 * Math.log(2) / duration, wd = 2 * Math.PI / (Math.max(damping, 0.05f) * duration);
        double omega = Math.hypot(decay, wd);
        return new Spring(decay / omega, omega, decay, duration);
    }

    /** Puts it at {@code ms} after its start. */
    void step(float ms) {
        if (ms >= duration) {
            progress = 1;
            carry = 0;
        } else if (Math.abs(zeta - 1) < CRITICAL) {
            double e = Math.exp(-omega * ms);
            carry = ms * e;
            progress = 1 - e - omega * carry;
        } else if (zeta < 1) {
            double wd = omega * Math.sqrt(1 - zeta * zeta), e = Math.exp(-zeta * omega * ms);
            carry = e * Math.sin(wd * ms) / wd;
            progress = 1 - e * Math.cos(wd * ms) - zeta * omega * carry;
        } else {
            double root = omega * Math.sqrt(zeta * zeta - 1), slow = zeta * omega - root, fast = zeta * omega + root;
            double s = Math.exp(-slow * ms), f = Math.exp(-fast * ms);
            carry = (s - f) / (fast - slow);
            progress = 1 - (fast * s - slow * f) / (fast - slow);
        }
    }

    /** How far along the way it is; {@code rest}: it goes on from what moved before it, whose speeds are apart. */
    float progress(boolean rest) {
        // At its end the speed it left with has come to nothing; one given no time left at none that is a number.
        return (float) (rest || carry == 0 ? progress : progress + leaves * carry);
    }

    /** How far (in ms, times the speed) a number that started at a unit of speed has been carried. */
    float carry() {
        return (float) carry;
    }

    /** How fast {@link #carry()} changes: its equation is {@code x'' = -2 ζ ω x' - ω² x}. */
    float carryRate() {
        return (float) (1 - progress - 2 * zeta * omega * carry);
    }

    /** How fast {@link #progress} changes, per ms. */
    float progressRate(boolean rest) {
        double rate = omega * omega * carry;
        return (float) (rest ? rate : rate + leaves * (1 - progress - 2 * zeta * omega * carry));
    }
}
