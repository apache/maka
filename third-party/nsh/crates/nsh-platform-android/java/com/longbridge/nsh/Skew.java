package com.longbridge.nsh;

import android.graphics.Matrix;
import android.os.Build;
import android.view.View;

/**
 * Skew, which a view has no property for ({@code animation.rs} `skew`): the view's own transform with a shear along x
 * before it, about the same pivot. It is drawn as the view's animation matrix (API 29 and later; not drawn below),
 * which {@code View.getMatrix} and the touches ViewGroup hands to children leave out: whatever maps points between a
 * view and its parent asks {@link #matrix} instead.
 */
final class Skew {
    private Skew() {}

    /** How far {@code view} shears: x moves by this much per pixel below the pivot; 0 for none. */
    static float of(View view) {
        if (Build.VERSION.SDK_INT < 29) return 0;
        Decor decor = Decor.of(view);
        // A screen and its root box have one decoration: only the screen is skewed.
        return decor != null && decor.skewed == view ? decor.skew : 0;
    }

    /** The transform of {@code view} in its parent, its skew included; not to be changed. */
    static Matrix matrix(View view) {
        float skew = of(view);
        if (skew == 0) return view.getMatrix();
        Matrix matrix = new Matrix(view.getMatrix());
        matrix.preSkew(skew, 0, view.getPivotX(), view.getPivotY());
        return matrix;
    }

    /**
     * What {@code view}'s animation matrix is for its skew, or null for none. It applies outside the view's transform
     * V, and the shear Q inside it: V Q V⁻¹. To be set again whenever either moves.
     */
    static Matrix outside(View view) {
        if (of(view) == 0) return null;
        Matrix inverse = new Matrix();
        // Edge on, or scaled to nothing: nothing shows.
        if (!view.getMatrix().invert(inverse)) return null;
        inverse.postConcat(matrix(view));
        return inverse;
    }

    /** Draws {@code view}, whose decoration is {@code decor}, skewed by {@code skew}. */
    static void set(View view, Decor decor, float skew) {
        if (Build.VERSION.SDK_INT < 29 || (skew == 0 && decor.skew == 0)) return;
        decor.skew = skew;
        decor.skewed = view;
        draw(view, decor);
    }

    /** Draws {@code view}'s skew again: its transform, its pivot or its size changed. */
    static void moved(View view) {
        if (of(view) != 0) draw(view, Decor.of(view));
    }

    private static void draw(View view, Decor decor) {
        if (decor.glass != null) decor.glass.place();
        else view.setAnimationMatrix(outside(view));
    }
}
