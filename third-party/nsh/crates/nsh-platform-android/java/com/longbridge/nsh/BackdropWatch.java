package com.longbridge.nsh;

import android.graphics.Matrix;
import android.graphics.Rect;
import android.os.SystemClock;
import android.view.View;
import android.view.ViewGroup;

/**
 * Whether what lies behind a shader's view (`sample_backdrop`, {@link Pictures#drawBehind}) may have changed since
 * its last picture. Taking that picture renders it on the GPU and reads it back on the UI thread
 * ({@link Pictures#take}), several milliseconds a frame; taken before every window frame, a small view over a still
 * screen whose shader animates (or anything else on the screen drawing anew) paid that on each one (#6234).
 *
 * It follows {@link Backdrop}'s rule, without its API 31 dependencies: every invalidation in the app's view
 * ({@link NshView#onDescendantInvalidated}) and every one a box reports later ({@link Box#changedAnywhere}) marks the
 * watches it may show in. A change of what a box draws inside its bounds ({@link Box#invalidateInside}, API 31+)
 * marks only the watches over those bounds; any other (a move, a new child, a scroll) marks all. A change inside
 * the view itself (its frames, its children) never shows in its backdrop; its own move or resize is caught by
 * comparing where it is with where the last picture was taken. Outside the app's view (a dialog's window) nothing
 * reports, and the backdrop is taken before every frame as before; so it is while a press ripple animates
 * anywhere ({@link Ripple#anyAnimating}) or an animated image plays behind the view
 * ({@link ImageBox#playsAnimation}): both draw on the RenderThread with no invalidation. A change inside a box's
 * bounds counts as bounded only while nothing from it up scales or turns.
 */
final class BackdropWatch {
    private static final java.util.ArrayList<BackdropWatch> watching = new java.util.ArrayList<>();
    private static final int[] at = new int[2];
    private static final Rect changedRect = new Rect();

    private final Box box;
    /** The view whose backdrop is pictured ({@link Box#shown}: the app's view for a screen shader). */
    private View view;
    /** The root of the window it is in, or null while not watching. */
    private View window;
    /** Whether something that may show in the backdrop changed since its last picture. */
    private boolean stale = true;
    /** Where the last picture was taken in the window (with the shader's overflow), and its size. */
    private final Rect recorded = new Rect();
    private final Matrix recordedMatrix = new Matrix();
    /** Whether the last picture drew an animated image, which changes with no report ({@link ImageBox#playsAnimation}). */
    private boolean live;

    BackdropWatch(Box box) {
        this.box = box;
        this.view = box.shown();
    }

    /** Starts watching (the view is attached and its shader reads its backdrop); the next picture is due. */
    void start() {
        view = box.shown();
        window = view.getRootView();
        stale = true;
        if (!watching.contains(this)) watching.add(this);
    }

    /** Stops watching; a picture is due once it starts again. */
    void stop() {
        watching.remove(this);
        window = null;
        stale = true;
    }

    /** The next picture is due whatever changed. */
    void invalidate() {
        stale = true;
    }

    /**
     * Whether a picture of `width` × `height` px (`margin` px of it beyond each side of the view) is due: something
     * behind changed, the view moved or resized, nothing reports changes in its window, or a ripple animates.
     */
    boolean due(int width, int height, int margin) {
        if (view != box.shown()) {
            view = box.shown();
            window = view.getRootView();
            stale = true;
        }
        if (stale || live || window == null || !observed()) return true;
        if (Ripple.anyAnimating()) return true;
        view.getLocationInWindow(at);
        return recorded.left != at[0] - margin || recorded.top != at[1] - margin || recorded.width() != width
                || recorded.height() != height || !recordedMatrix.equals(Skew.matrix(view));
    }

    /** A picture of `width` × `height` px (`margin` px beyond each side) was taken now. */
    void taken(int width, int height, int margin) {
        view.getLocationInWindow(at);
        recorded.set(at[0] - margin, at[1] - margin, at[0] - margin + width, at[1] - margin + height);
        recordedMatrix.set(Skew.matrix(view));
        live = liveBehind(view);
        stale = false;
    }

    /** Whether anything drawn before `view` (its ancestors' earlier children, as {@link Pictures#drawBehind} draws) plays an animated image. */
    private static boolean liveBehind(View view) {
        View next = view;
        for (android.view.ViewParent p = view.getParent(); p instanceof ViewGroup; p = p.getParent()) {
            ViewGroup group = (ViewGroup) p;
            for (int i = 0; i < group.getChildCount(); i++) {
                View child = group.getChildAt(i);
                if (child == next) break;
                if (child.getVisibility() == View.VISIBLE && plays(child)) return true;
            }
            next = group;
        }
        return false;
    }

    private static boolean plays(View v) {
        if (v instanceof ImageBox && ((ImageBox) v).playsAnimation()) return true;
        if (!(v instanceof ViewGroup)) return false;
        ViewGroup group = (ViewGroup) v;
        for (int i = 0; i < group.getChildCount(); i++) {
            View child = group.getChildAt(i);
            if (child.getVisibility() == View.VISIBLE && plays(child)) return true;
        }
        return false;
    }

    /** Whether invalidations behind the view reach {@link #changed}: it is in the app's view. */
    private boolean observed() {
        if (view instanceof NshView) return true;
        for (android.view.ViewParent p = view.getParent(); p instanceof View; p = p.getParent()) {
            if (p instanceof NshView) return true;
        }
        return false;
    }

    /**
     * `target` (under `outer`, which no change above reaches) invalidated; `inside` when only what it draws inside
     * its bounds changed ({@link Box#invalidateInside}). Each watch it may show in is due a picture.
     */
    static void changed(View outer, View target, boolean inside) {
        if (watching.isEmpty()) return;
        boolean bounded = false;
        if (inside && target.getWidth() > 0 && target.getHeight() > 0 && movesOnly(target)) {
            target.getLocationInWindow(at);
            changedRect.set(at[0], at[1], at[0] + target.getWidth(), at[1] + target.getHeight());
            bounded = true;
        }
        View window = outer.getRootView();
        for (int i = 0; i < watching.size(); i++) {
            BackdropWatch watch = watching.get(i);
            if (watch.stale || watch.window != window) continue;
            if (target == watch.view || within(target, watch.view)) continue;
            if (!bounded || Rect.intersects(changedRect, watch.recorded)) watch.stale = true;
        }
    }

    /**
     * Whether `view` is a descendant of `group` (up to the root: a screen shader's view, the `NshView`, is above the
     * outermost box a report comes from).
     */
    private static boolean within(View view, View group) {
        for (android.view.ViewParent p = view.getParent(); p instanceof View; p = p.getParent()) {
            if (p == group) return true;
        }
        return false;
    }

    /**
     * Whether nothing from `view` up scales or turns, so its box in the window is its location there and its size
     * (a scaled container's child changing inside its bounds would otherwise be measured too small).
     */
    private static boolean movesOnly(View view) {
        float[] m = null;
        for (android.view.ViewParent p = view.getParent(); ; p = p.getParent()) {
            Matrix matrix = Skew.matrix(view);
            if (!matrix.isIdentity()) {
                if (m == null) m = new float[9];
                matrix.getValues(m);
                if (m[Matrix.MSCALE_X] != 1 || m[Matrix.MSCALE_Y] != 1 || m[Matrix.MSKEW_X] != 0
                        || m[Matrix.MSKEW_Y] != 0 || m[Matrix.MPERSP_0] != 0 || m[Matrix.MPERSP_1] != 0
                        || m[Matrix.MPERSP_2] != 1) {
                    return false;
                }
            }
            if (!(p instanceof View)) return true;
            view = (View) p;
        }
    }
}
