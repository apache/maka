package com.longbridge.nsh;

import android.animation.Animator;
import android.animation.AnimatorListenerAdapter;
import android.animation.ValueAnimator;
import android.annotation.TargetApi;
import android.graphics.Insets;
import android.view.MotionEvent;
import android.view.VelocityTracker;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsAnimationControlListener;
import android.view.WindowInsetsAnimationController;
import android.view.WindowInsetsController;
import android.view.animation.DecelerateInterpolator;

/**
 * The software keyboard under a finger that drags a scroll view with {@code keyboardDismissMode} "interactive": once
 * the finger reaches the keyboard's top edge, the edge stays at the finger, down and up again, and on release the
 * keyboard goes on the way the finger moved, or to the nearer end. As {@code UIScrollView}'s; Android 11+, which lets
 * an app drive the keyboard (only loaded there).
 *
 * <p>The app keeps its room for the keyboard during the drag, as on iOS, though the system reports the keyboard gone
 * from the moment it hands it over: {@link #layoutHeight} holds the height, so a bar above the keyboard does not drop
 * behind it, and lets go as the keyboard starts to leave for good, so the bar goes down with it.
 */
@TargetApi(30)
final class KeyboardDrag implements WindowInsetsAnimationControlListener {
    /** A release faster than this, in dp a second, decides the way the keyboard goes. */
    private static final float FLING = 300;
    /** How long the keyboard takes over its whole height once released. */
    private static final int SETTLE_MS = 250;

    private final View root;
    private final float density;
    /** The keyboard went away by this drag. */
    private final Runnable dismissed;
    private final VelocityTracker velocity = VelocityTracker.obtain();
    private WindowInsetsAnimationController controller;
    private ValueAnimator settling;
    private float fingerY;
    private boolean released, over;
    /** The keyboard's height as the drag began, and whether the app's layout still has it. */
    private final int height;
    private boolean holding = true;
    /** Down positive, pixels a second. */
    private float releaseVelocity;

    private KeyboardDrag(View root, int height, float density, Runnable dismissed) {
        this.root = root;
        this.height = height;
        this.density = density;
        this.dismissed = dismissed;
    }

    /**
     * Takes the keyboard of {@code view}'s window when the finger of {@code e} is at or below its top edge; null while
     * it is above, and where no keyboard is docked at the window's bottom.
     */
    static KeyboardDrag begin(View view, MotionEvent e, float density, Runnable dismissed) {
        View root = view.getRootView();
        WindowInsets insets = root.getRootWindowInsets();
        WindowInsetsController window = root.getWindowInsetsController();
        if (insets == null || window == null || !insets.isVisible(WindowInsets.Type.ime())) return null;
        int height = insets.getInsets(WindowInsets.Type.ime()).bottom;
        if (height <= 0 || e.getRawY() < bottom(root) - height) return null;
        KeyboardDrag drag = new KeyboardDrag(root, height, density, dismissed);
        drag.move(e);
        window.controlWindowInsetsAnimation(WindowInsets.Type.ime(), -1, null, null, drag);
        return drag;
    }

    /** Where the window ends, on the screen. */
    private static int bottom(View root) {
        int[] at = new int[2];
        root.getLocationOnScreen(at);
        return at[1] + root.getHeight();
    }

    /** Whether the keyboard came to rest, or the system took it back: a new drag may take it. */
    boolean over() {
        return over;
    }

    /** How high the keyboard is for the layout of the window of {@code in}, which the system says is {@code reported}. */
    int layoutHeight(View in, int reported) {
        if (!holding || in.getRootView() != root) return reported;
        // Back at rest where it was: the system's word counts again.
        if (over && reported > 0) holding = false;
        return holding ? height : reported;
    }

    /** The app lays out by what the system reports again. */
    private void letGo() {
        if (!holding) return;
        holding = false;
        root.requestApplyInsets();
    }

    void move(MotionEvent e) {
        if (released) return;
        fingerY = e.getRawY();
        // On the screen: the view may move under the finger.
        MotionEvent screen = MotionEvent.obtain(e);
        screen.setLocation(e.getRawX(), e.getRawY());
        velocity.addMovement(screen);
        screen.recycle();
        follow();
    }

    /** The finger lifted, or the touch went to another view. */
    void release() {
        if (released) return;
        released = true;
        velocity.computeCurrentVelocity(1000);
        releaseVelocity = velocity.getYVelocity();
        velocity.recycle();
        // Before the system handed the keyboard over (a quick flick): once it does.
        if (controller != null) settle();
    }

    private void follow() {
        if (controller == null) return;
        place(bottom(root) - fingerY);
    }

    /** Shows {@code height} pixels of the keyboard. */
    private void place(float height) {
        int shown = controller.getShownStateInsets().bottom, hidden = controller.getHiddenStateInsets().bottom;
        int at = Math.round(Math.max(hidden, Math.min(shown, height)));
        float fraction = shown == hidden ? 1 : (float) (at - hidden) / (shown - hidden);
        controller.setInsetsAndAlpha(Insets.of(0, 0, 0, at), 1f, fraction);
    }

    private void settle() {
        int shown = controller.getShownStateInsets().bottom, hidden = controller.getHiddenStateInsets().bottom;
        int from = controller.getCurrentInsets().bottom;
        boolean show = Math.abs(releaseVelocity) > FLING * density
                ? releaseVelocity < 0 : from - hidden > (shown - hidden) / 2;
        if (!show) letGo();
        int to = show ? shown : hidden;
        if (from == to || shown == hidden) {
            finish(show);
            return;
        }
        settling = ValueAnimator.ofFloat(from, to);
        settling.setDuration(Math.max(1, SETTLE_MS * Math.abs(to - from) / (shown - hidden)));
        settling.setInterpolator(new DecelerateInterpolator());
        settling.addUpdateListener(a -> {
            if (!over) place((float) a.getAnimatedValue());
        });
        settling.addListener(new AnimatorListenerAdapter() {
            @Override
            public void onAnimationEnd(Animator a) {
                if (!over) finish(show);
            }
        });
        settling.start();
    }

    private void finish(boolean show) {
        controller.finish(show);
        if (!show) dismissed.run();
    }

    @Override
    public void onReady(WindowInsetsAnimationController controller, int types) {
        this.controller = controller;
        follow();
        if (released) settle();
    }

    @Override
    public void onFinished(WindowInsetsAnimationController controller) {
        over = true;
    }

    @Override
    public void onCancelled(WindowInsetsAnimationController controller) {
        // The system moves the keyboard itself (another field took the focus, the window lost it).
        over = true;
        letGo();
        if (settling != null) settling.cancel();
    }
}
