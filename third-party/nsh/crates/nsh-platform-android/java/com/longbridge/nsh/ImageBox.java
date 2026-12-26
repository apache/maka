package com.longbridge.nsh;

import android.annotation.SuppressLint;
import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.BitmapShader;
import android.graphics.Canvas;
import android.graphics.Matrix;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.PorterDuff;
import android.graphics.PorterDuffColorFilter;
import android.graphics.Rect;
import android.graphics.Shader;
import android.graphics.drawable.Animatable;
import android.graphics.drawable.Drawable;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.view.View;
import java.lang.ref.WeakReference;

/** An image drawn inside the view's rounded shape (always clipped). */
@SuppressLint("ViewConstructor")
final class ImageBox extends View implements Node {
    final Decor decor = new Decor();

    // `clipPath`: what it draws shows, and touches reach it and its
    // children, only inside it (`Decor.drawClipped`, `Decor.clipsOut`).
    @Override
    public void draw(android.graphics.Canvas canvas) {
        decor.drawClipped(canvas, this, () -> {
            decor.drawUnder(canvas, this);
            super.draw(canvas);
        });
    }

    /** `pointerEvents` (`Box`'s codes): none and box-none let touches through to the views below (#6144). */
    int pointerEvents;

    /** Hovers follow pointerEvents as touches do: none and box-none pass them to the views below. */
    @Override
    protected boolean dispatchHoverEvent(android.view.MotionEvent e) {
        return pointerEvents != 1 && pointerEvents != 2 && super.dispatchHoverEvent(e);
    }

    @Override
    public boolean dispatchTouchEvent(android.view.MotionEvent e) {
        if (pointerEvents == 1 || pointerEvents == 2) return false;
        // Under a sibling that takes touches there, the touch is that one's (Box.covered).
        if (e.getActionMasked() == android.view.MotionEvent.ACTION_DOWN && Box.covered(this)) return false;
        if (e.getActionMasked() == android.view.MotionEvent.ACTION_DOWN && decor.clipsOut(this, e.getX(), e.getY())) {
            return false;
        }
        return super.dispatchTouchEvent(e);
    }

    /** An outer box shadow draws outside the bounds, and compositing the
     * view at alpha < 1 into the bounds-clipped offscreen buffer would cut
     * it; such a view reports no overlapping rendering, so the alpha
     * applies per draw op and the shadow fades with the content. */
    @Override
    public boolean hasOverlappingRendering() {
        if (decor.hasOuterShadows()) return false;
        return previous != null
                || decor.hasAnyDecoration()
                || getForeground() != null
                || (getBackground() != null && getBackground() != decor);
    }

    final int id;
    int resizeMode; // 0 cover, 1 contain, 2 stretch, 3 center, 4 scale-down
    /**
     * {@code objectPosition}: per axis a distance from the start edge (left, top) or, with the axis's bit 1, the
     * end edge; with its bit 2 a fraction of the free space, else pixels. Bits 0-1 are x's, 2-3 y's. The center
     * by default.
     */
    float positionX = 0.5f, positionY = 0.5f;
    int positionFlags = 2 | (2 << 2);
    /** {@code imageRendering: "pixelated"}: enlarged pixels stay sharp squares (no bitmap filtering). */
    private boolean pixelated;

    /** Sets how the image's pixels are scaled. */
    void setRendering(boolean pixelated) {
        if (this.pixelated == pixelated) return;
        this.pixelated = pixelated;
        paint.setFilterBitmap(!pixelated);
        if (previousPaint != null) previousPaint.setFilterBitmap(!pixelated);
        invalidate();
    }
    String uri;
    /** Declared `ImageSource` size in points (0, 0 when undeclared) and file-name density, and the placeholder's own. */
    float srcDeclW, srcDeclH, srcDensity = 1f, phDeclW, phDeclH, phDensity = 1f;
    /** Size the pending load decodes at (0: none pending; {@link Images#UNSIZED} for a box with no size, {@link
     * Images#NATURAL} for {@code center}). */
    int requestedPx;
    /** The cover box the pending load decodes for (both 0: none), as {@link Images#request} takes it. */
    int coverWidth, coverHeight;
    final Images.Callback callback;
    private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG | Paint.FILTER_BITMAP_FLAG);
    private final Matrix matrix = new Matrix();
    private Path path;

    private Path path() {
        if (path == null) path = new Path();
        return path;
    }
    private final android.graphics.RectF dest = new android.graphics.RectF();

    ImageBox(Context context, int id, Images.Callback callback, Images.Callback placeholderCallback) {
        super(context);
        this.id = id;
        this.callback = callback;
        this.placeholderCallback = placeholderCallback;
        decor.bordersAbove = true;
        decor.decorate(this);
    }

    Mounter mounter;

    @Override
    public int nodeId() {
        return id;
    }

    @Override
    public void onVisibilityAggregated(boolean isVisible) {
        super.onVisibilityAggregated(isVisible);
        hidden = !isVisible;
        if (hidden) expireHiddenFade();
        if (mounter != null) mounter.keyframeVisibility(id, isVisible);
    }

    @Override
    protected void onSizeChanged(int w, int h, int oldw, int oldh) {
        super.onSizeChanged(w, h, oldw, oldh);
        decor.applyPivot(this);
    }

    /** Press handling, once the view has press listeners. */
    Pressable press;

    @android.annotation.SuppressLint("ClickableViewAccessibility")
    @Override
    public boolean onTouchEvent(android.view.MotionEvent e) {
        return press != null && press.onTouchEvent(e);
    }

    @Override
    public boolean performClick() {
        super.performClick();
        if (press != null) press.click();
        return true;
    }

    /** `placeholder`, `blurRadius` (px), `fadeDuration` (ms, -1: the default). */
    String placeholderUri;
    int blurPx;
    int fadeMs = -1;
    /** Size the pending placeholder load decodes at, as {@link #requestedPx}. */
    int placeholderPx;
    /** The cover box the pending placeholder load decodes for, as {@link #coverWidth}. */
    int placeholderCoverWidth, placeholderCoverHeight;
    /** The image (not its placeholder) is shown. */
    boolean imageShown;
    /** The size the layout gave it, which a layout animation is still growing it to ({@link Mounter#sharpenImage}). */
    int laidWidth, laidHeight;
    /** The pending source load decodes the shown image again, larger ({@link Mounter#sharpenImage}). */
    boolean sharpening;
    /** The side the image was last decoded again at (0: it was not): decoded again only for a larger one. */
    int sharpenedSide;
    /** The current source load settled (either succeeded or failed): unrelated frames do not retry it. */
    boolean imageSettled;
    /** The current placeholder load settled (either succeeded or failed): unrelated frames do not retry it. */
    boolean placeholderSettled;
    /** The source or the placeholder is a pixel buffer (`ImageSrc::rgba`): copied into a bitmap, not decoded. */
    boolean pixelSource, pixelPlaceholder;
    final Images.Callback placeholderCallback;

    private int tint;
    /** What is shown: a Bitmap or an animated Drawable. */
    private Images.Image current;
    /** What it fades in over (a placeholder). */
    private Images.Image previous;
    /** Natural size of the shown image and of the fading placeholder, in points (not screen pixels). */
    private float contentNatW, contentNatH, previousNatW, previousNatH;
    private final float[] natScratch = new float[2];
    private final float[] fitScratch = new float[4];
    private Paint previousPaint;

    private Paint previousPaint() {
        if (previousPaint == null) {
            previousPaint = new Paint(Paint.ANTI_ALIAS_FLAG | Paint.FILTER_BITMAP_FLAG);
            previousPaint.setColorFilter(paint.getColorFilter());
        }
        return previousPaint;
    }
    private long fadeStart;
    private int fading;
    // A child attached under an invisible parent can miss the initial visibility callback.
    // Rely on a last draw only after Android has reported this view visible.
    private boolean hidden = true;
    private Handler fadeExpiry;

    /**
     * A covered screen or a background window may never draw the last frame of a fade. Keep the placeholder
     * until the normal deadline in case the screen returns sooner. Only a hidden fade holding a bitmap needs a
     * callback, including when a download finishes after the screen was covered.
     */
    private void expireHiddenFade() {
        if (previous == null || fadeExpiry != null) return;
        long end = fadeStart + fading;
        if (end <= SystemClock.uptimeMillis()) {
            finishFade();
            return;
        }
        // An app can choose a long fade. Its deadline must not keep a detached window alive.
        WeakReference<ImageBox> target = new WeakReference<>(this);
        fadeExpiry = new Handler(Looper.getMainLooper());
        fadeExpiry.postAtTime(() -> {
            ImageBox view = target.get();
            if (view != null) {
                view.fadeExpiry = null;
                view.finishFade();
            }
        }, end);
    }

    private void finishFade() {
        if (fadeExpiry != null) {
            fadeExpiry.removeCallbacksAndMessages(null);
            fadeExpiry = null;
        }
        fading = 0;
        if (previous != null) {
            previous.release();
            previous = null;
            // The shader itself holds the bitmap too.
            previousPaint.setShader(null);
        }
    }

    /** `tintColor`: draws the image's opaque pixels in one color (0: none). */
    void setTint(int color) {
        tint = color;
        PorterDuffColorFilter filter = (color >>> 24) == 0 ? null : new PorterDuffColorFilter(color, PorterDuff.Mode.SRC_IN);
        paint.setColorFilter(filter);
        if (previousPaint != null) previousPaint.setColorFilter(filter);
        if (current != null && current.content instanceof Drawable) ((Drawable) current.content).setColorFilter(filter);
        invalidate();
    }

    /** Shows {@code decoded} as the source image (not its placeholder), fading in over {@code fadeMs}. */
    void setImage(Images.Image decoded, int fadeMs) {
        setImage(decoded, fadeMs, false);
    }

    /** Shows {@code decoded} (a Bitmap or an animated Drawable, or nothing), fading in over {@code fadeMs}; its natural points come from {@code placeholder}'s or the source's parameters. */
    void setImage(Images.Image decoded, int fadeMs, boolean placeholder) {
        Object image = decoded == null ? null : decoded.content;
        Object content = current == null ? null : current.content;
        if (content instanceof Drawable && content != image) {
            Drawable old = (Drawable) content;
            if (old instanceof Animatable) ((Animatable) old).stop();
            old.setCallback(null);
        }
        Images.Image next = decoded == null ? null : decoded.retain();
        finishFade();
        previous = fadeMs > 0 && content instanceof Bitmap ? current : null;
        if (previous == null && current != null) current.release();
        current = next;
        previousNatW = contentNatW;
        previousNatH = contentNatH;
        if (previous != null) previousPaint().setShader(shader((Bitmap) previous.content));
        if (decoded != null) {
            ImageFit.naturalPoints(decoded.width, decoded.height, decoded.vector, decoded.intrinsicWidth, decoded.intrinsicHeight,
                    placeholder ? phDeclW : srcDeclW, placeholder ? phDeclH : srcDeclH,
                    placeholder ? phDensity : srcDensity, natScratch);
            contentNatW = natScratch[0];
            contentNatH = natScratch[1];
        } else {
            contentNatW = contentNatH = 0;
        }
        paint.setShader(image instanceof Bitmap ? shader((Bitmap) image) : null);
        if (image instanceof Drawable) {
            Drawable d = (Drawable) image;
            d.setCallback(this);
            d.setColorFilter(paint.getColorFilter());
            if (d instanceof Animatable) ((Animatable) d).start();
        }
        fading = image == null ? 0 : fadeMs;
        fadeStart = SystemClock.uptimeMillis();
        if (hidden) expireHiddenFade();
        invalidate();
    }

    /** What is shown (an image or its placeholder), or null. */
    Images.Image shown() {
        return current;
    }

    /**
     * Whether it plays an animated image: an `AnimatedImageDrawable` on a hardware canvas is advanced by the
     * RenderThread, invalidating nothing on the UI thread ({@link BackdropWatch}).
     */
    boolean playsAnimation() {
        Object content = current == null ? null : current.content;
        return content instanceof Animatable && ((Animatable) content).isRunning();
    }

    private static BitmapShader shader(Bitmap bitmap) {
        return new BitmapShader(bitmap, Shader.TileMode.CLAMP, Shader.TileMode.CLAMP);
    }

    /**
     * The animated image asks for its next frame: out of sight ({@link Mounter#inSight}) it pauses instead, held
     * until it comes into sight ({@link #showHeld}). HWUI draws a window frame for any view invalidated, seen or not,
     * and a GIF scrolled away below a page kept redrawing all of it.
     */
    @Override
    public void invalidateDrawable(Drawable who) {
        if (mounter != null && current != null && who == current.content && who instanceof Animatable
                && !mounter.inSight(this)) {
            ((Animatable) who).stop();
            mounter.holdImage(this);
            return;
        }
        super.invalidateDrawable(who);
    }

    /** Plays the animation paused out of sight ({@link #invalidateDrawable}) again, from the frame it stopped at. */
    void showHeld() {
        if (current != null && current.content instanceof Animatable && isAttachedToWindow()) {
            ((Animatable) current.content).start();
        }
        invalidate();
    }

    @Override
    protected boolean verifyDrawable(Drawable who) {
        return who == decor || (current != null && who == current.content) || super.verifyDrawable(who);
    }

    @Override
    protected void onDetachedFromWindow() {
        super.onDetachedFromWindow();
        if (current != null && current.content instanceof Animatable) ((Animatable) current.content).stop();
    }

    @Override
    protected void onAttachedToWindow() {
        super.onAttachedToWindow();
        if (current != null && current.content instanceof Animatable) ((Animatable) current.content).start();
    }

    @Override
    protected void onDraw(Canvas canvas) {
        if (getWidth() == 0 || getHeight() == 0) return;
        float alpha = 1;
        if (fading > 0) {
            alpha = Math.min(1, (SystemClock.uptimeMillis() - fadeStart) / (float) fading);
            if (alpha < 1) postInvalidateOnAnimation();
            else finishFade();
        }
        if (previous != null) draw(canvas, previous.content, previousNatW, previousNatH, previousPaint(), 255);
        if (current != null) draw(canvas, current.content, contentNatW, contentNatH, paint, Math.round(alpha * 255));
        decor.drawBorders(canvas);
    }

    /** Draws {@code image} into its fitted destination rectangle, inside the view's shape. */
    private void draw(Canvas canvas, Object image, float natWPt, float natHPt, Paint paint, int alpha) {
        float vw = getWidth(), vh = getHeight();
        float bw, bh;
        if (image instanceof Bitmap) {
            bw = ((Bitmap) image).getWidth();
            bh = ((Bitmap) image).getHeight();
        } else {
            bw = Math.max(1, ((Drawable) image).getIntrinsicWidth());
            bh = Math.max(1, ((Drawable) image).getIntrinsicHeight());
        }
        float screenDensity = getResources().getDisplayMetrics().density;
        ImageFit.fitDest(vw, vh, bw, bh, natWPt, natHPt, screenDensity, resizeMode, positionX, positionY, positionFlags, fitScratch);
        float dx = fitScratch[0], dy = fitScratch[1], dw = fitScratch[2], dh = fitScratch[3];
        matrix.reset();
        matrix.setScale(dw / bw, dh / bh);
        matrix.postTranslate(dx, dy);
        // Only where the image is (a shader clamps: repeats edge pixels).
        dest.set(dx, dy, dx + dw, dy + dh);
        canvas.save();
        canvas.clipRect(dest);
        if (decor.rounded()) {
            Path shape = decor.shape(new Rect(0, 0, getWidth(), getHeight()), 0, path());
            if (image instanceof Bitmap) {
                paint.getShader().setLocalMatrix(matrix);
                paint.setAlpha(alpha);
                canvas.drawPath(shape, paint);
            } else {
                Drawable d = (Drawable) image;
                canvas.clipPath(shape);
                canvas.concat(matrix);
                d.setBounds(0, 0, (int) bw, (int) bh);
                d.setAlpha(alpha);
                d.draw(canvas);
            }
        } else if (image instanceof Bitmap) {
            paint.getShader().setLocalMatrix(matrix);
            paint.setAlpha(alpha);
            canvas.drawRect(0, 0, vw, vh, paint);
        } else {
            Drawable d = (Drawable) image;
            canvas.clipRect(0, 0, vw, vh);
            canvas.concat(matrix);
            d.setBounds(0, 0, (int) bw, (int) bh);
            d.setAlpha(alpha);
            d.draw(canvas);
        }
        canvas.restore();
    }
}
