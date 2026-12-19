package com.longbridge.nsh;

import android.content.res.ColorStateList;
import android.graphics.Canvas;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.LayerDrawable;
import android.graphics.drawable.RippleDrawable;
import android.os.Build;
import android.os.SystemClock;
import android.view.View;

/**
 * A press ripple that a backdrop's software picture leaves out
 * ({@link Backdrop#recording}). A RippleDrawable starts the animation of a
 * press or a release on the next canvas it draws on: drawn into the picture
 * first, it would start it in software and skip it there, then draw on the
 * RenderThread with animations that never started, showing nothing (#4281).
 * A backdrop over an animating ripple records into its node instead
 * ({@link #animatingIn}), which starts the animation where it shows.
 */
final class Ripple extends RippleDrawable {
    /**
     * How long a ripple still animates after its press ends: Android 12+'s exit runs 375 ms, after
     * waiting up to 450 ms for the press's animation to finish.
     */
    private static final long SETTLE_MS = 1000;

    private boolean pressed;
    private long changedAt = -SETTLE_MS;
    /** Ripples pressed now, and when one last changed ({@link #anyAnimating}). */
    private static int pressedCount;
    private static long lastChangedAt = -SETTLE_MS;

    Ripple(ColorStateList color, Drawable content, Drawable mask) {
        super(color, content, mask);
    }

    @Override
    protected boolean onStateChange(int[] state) {
        boolean now = false;
        for (int s : state) {
            if (s == android.R.attr.state_pressed) now = true;
        }
        if (now != pressed) {
            pressed = now;
            changedAt = SystemClock.uptimeMillis();
            pressedCount = Math.max(0, pressedCount + (now ? 1 : -1));
            lastChangedAt = changedAt;
        }
        return super.onStateChange(state);
    }

    @Override
    public void draw(Canvas canvas) {
        // Backdrop needs API 31; checking first keeps older systems from loading it.
        if (Build.VERSION.SDK_INT >= 31 && Backdrop.recording && !canvas.isHardwareAccelerated()) return;
        super.draw(canvas);
    }

    /**
     * Whether any ripple is pressed or still animating ({@link BackdropWatch}). A ripple dropped while pressed
     * counts until the process ends: at worst a backdrop is pictured on every frame, as it was before.
     */
    static boolean anyAnimating() {
        return pressedCount > 0 || SystemClock.uptimeMillis() - lastChangedAt < SETTLE_MS;
    }

    /** Whether a ripple of `view` (its foreground, or a layer of its background) is pressed or still animating. */
    static boolean animatingIn(View view) {
        return animating(view.getForeground()) || animating(view.getBackground());
    }

    private static boolean animating(Drawable d) {
        if (d instanceof Ripple) {
            Ripple ripple = (Ripple) d;
            return ripple.pressed || SystemClock.uptimeMillis() - ripple.changedAt < SETTLE_MS;
        }
        if (d instanceof LayerDrawable) {
            LayerDrawable layers = (LayerDrawable) d;
            for (int i = 0; i < layers.getNumberOfLayers(); i++) {
                if (animating(layers.getDrawable(i))) return true;
            }
        }
        return false;
    }
}
