package com.longbridge.nsh;

import android.animation.Animator;
import android.animation.TimeInterpolator;

/** A {@link Tween} as the interpolator of the {@code ValueAnimator} that runs it. */
final class AnimatorTween extends Tween implements TimeInterpolator {
    /** On {@code spring}, or on {@code curve} when that is {@code null}. */
    AnimatorTween(TimeInterpolator curve, Spring spring, float[] from, float[] to, int[] fromColors, int[] toColors) {
        super(curve != null ? curve::getInterpolation : null, spring, from, to, fromColors, toColors);
    }

    /** The one {@code animator} runs, or {@code null}. */
    static Tween of(Animator animator) {
        TimeInterpolator interpolator = animator != null ? animator.getInterpolator() : null;
        return interpolator instanceof Tween ? (Tween) interpolator : null;
    }
}
