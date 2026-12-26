package com.longbridge.nsh;

import android.animation.ValueAnimator;
import android.annotation.SuppressLint;
import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Rect;
import android.os.Build;
import android.view.MotionEvent;
import android.view.ScaleGestureDetector;
import android.view.VelocityTracker;
import android.view.View;
import android.view.ViewConfiguration;
import android.view.ViewGroup;
import android.view.ViewParent;
import android.view.WindowInsets;
import android.view.inputmethod.InputMethodManager;
import android.widget.FrameLayout;
import android.widget.HorizontalScrollView;
import android.widget.OverScroller;
import android.widget.ProgressBar;
import android.widget.ScrollView;

/**
 * `<scroll>` and lists: a platform ScrollView (native fling and overscroll
 * effect) whose content box is sized by the core, plus pull to refresh,
 * paging and snapping, drag / momentum events and
 * `keyboardShouldPersistTaps`.
 *
 * Pull to refresh looks like Material's swipe-to-refresh: the content stays
 * where it is and a round indicator (a spinner on a raised disc) comes down
 * from the top edge with the pull, resting below it while refreshing. An app
 * that draws its own indicator (`refreshIndicator`) gets the room for it
 * instead: the content moves down with the pull and keeps that room while
 * refreshing.
 */
@SuppressLint("ViewConstructor")
final class ScrollBox extends FrameLayout implements Node {
    final Mounter mounter;
    final int id;
    final Decor decor = new Decor();

    // `clipPath`: what it draws shows, and touches reach it and its
    // children, only inside it (`Decor.drawClipped`, `Decor.clipsOut`).
    @Override
    public void draw(android.graphics.Canvas canvas) {
        decor.drawClipped(canvas, this, () -> super.draw(canvas));
    }

    /** An outer box shadow draws outside the bounds, and compositing the
     * view at alpha < 1 into the bounds-clipped offscreen buffer would cut
     * it; such a view reports no overlapping rendering, so the alpha
     * applies per draw op and the shadow fades with the content. */
    @Override
    public boolean hasOverlappingRendering() {
        return !decor.hasOuterShadows();
    }

    /** The events it listens to, kinds below 64 ({@link Mounter#wants} has all). */
    long events;
    boolean horizontal;
    int dismissMode; // 0 none, 1 on drag, 2 interactive
    private FrameLayout scroller;
    final Content content;
    /** The platform's refresh indicator: a spinner on a raised disc ({@link #disc}). */
    private final ProgressBar spinner;
    private final android.graphics.drawable.GradientDrawable disc = new android.graphics.drawable.GradientDrawable();
    private boolean refreshing;
    /**
     * How far it is pulled past its top, or the travel kept while refreshing (px): the platform's indicator comes
     * down this far from above the top edge; an app's own indicator gets it as the content's offset.
     */
    private float pull;
    private boolean pulling;
    private float startY;
    /** A touch is down on it (its dispatch saw the down and no up or cancel since): a pan gate around it blocks it. */
    boolean touching;
    /** The down time of the touch whose DOWN this view took (-1: none yet). */
    private long downTime = -1;
    private final Runnable settled = this::settled;

    // `ScrollBehavior`; offsets and lengths in dp.
    private boolean paging, enabled = true, bounces = true, oneStep;
    /** A JS responder inside keeps the touches (`onResponderGrant` returned true). */
    boolean jsBlocked;
    /** The pan of a view inside activated (`panActivation`): it keeps the touches. */
    boolean gateBlocked;
    private float snapInterval, deceleration;
    private float[] snapOffsets = new float[0];
    private int snapAlignment; // 0 start, 1 center, 2 end
    private int keyboardTaps; // 0 never, 1 always, 2 handled
    /** `contentInset` (px) and the room kept for the keyboard below it. */
    private int insetTop, insetRight, insetBottom, insetLeft, keyboardPadding;
    /**
     * `scrollbarInset` (px): where the scroll bar keeps from the edges, the keyboard's room added below. Without
     * one ({@code barSet} false) the bar keeps within the paddings, as the platform places it.
     */
    private int barTop, barRight, barBottom, barLeft;
    private boolean barSet;

    // The current gesture.
    /** The user dragged the content. */
    private boolean dragging;
    /** The scroll view flung (or snapped) after the drag: gliding. */
    private boolean flung, momentum;
    /** This touch only dismisses the keyboard (`keyboardShouldPersistTaps`); -1: it does not. */
    private int tapMode = -1;
    /** Where this touch went down, and whether it moved past the slop since (a drag at an edge scrolls nothing). */
    private float tapX, tapY;
    private boolean tapMoved;
    /**
     * The box a touch on the scroll view itself presses: its content box, which has its id, when it listens to
     * presses, else the nearest box around it that does ({@link #pressTarget}). A UIKit press recognizer on a scroll
     * view or around it sees the touches that land on the scroll view; a platform scroll view takes them all here,
     * so this view hands that box the touch until it turns into a scroll. Null: no box, or a view inside took it.
     */
    private Box pressBox;
    /**
     * This view is dispatching a touch. The user's drag scrolls the content
     * synchronously inside that call (a nested scroll view hands it the rest
     * there too); commands, their glides, layout catching up (`payOwed`) and
     * the host's handle scroll outside it. Only a scroll inside it is the
     * user's drag, which takes the touches from the views inside.
     */
    private boolean dispatching;
    /**
     * Frames the platform scroll view drew. It draws again each frame while
     * its overscroll effect (Android 12's stretch) relaxes, which moves no
     * view: the test agent counts the frames as movement
     * ({@link TestAgent#animating}), since a touch caught then only stops
     * the stretch, and presses nothing.
     */
    int frames;

    // The host's handle (`NshScrollHandle`, `NshView.watchScroll`).
    /** The {@code nativeID} the host watches it by (null: none). */
    String hostKey;
    /** It was deleted, or its app stopped. */
    boolean unmounted;
    /** Deleted, and only its removal animation still shows it: touches go to the views below. */
    boolean retired;
    /** Hear every offset and content size change. */
    final java.util.List<NshScrollListener> hostListeners = new java.util.concurrent.CopyOnWriteArrayList<>();
    /** A transparent navigation header following this scroll view (`headerBackgroundOnScroll`). */
    java.util.function.IntConsumer headerScrollListener;
    /** A smooth scroll of the host's may still be running. */
    private boolean hostAnimating;

    /** The scrolled content, sized by the core (`ScrollContent`). */
    static final class Content extends Box {
        int contentWidth, contentHeight;
        /**
         * Children the scroll view draws itself, after the content and its fading edges: the built-in scroll bar
         * (the pinned sticky cell), which `fadingEdgeLength` leaves whole. Empty without fading edges.
         */
        View[] lifted = NONE;
        private boolean drawingLifted;
        static final View[] NONE = new View[0];

        Content(Context context, Mounter mounter, int id) {
            super(context, mounter, id);
        }

        @Override
        protected boolean drawChild(Canvas canvas, View child, long drawingTime) {
            if (!drawingLifted) {
                for (View v : lifted) if (v == child) return false;
            }
            return super.drawChild(canvas, child, drawingTime);
        }

        /** Draws the {@link #lifted} children, on a canvas in this view's coordinates. */
        void drawLifted(Canvas canvas, long drawingTime) {
            drawingLifted = true;
            try {
                for (View v : lifted) {
                    if (v.getParent() == this && v.getVisibility() == VISIBLE) drawChild(canvas, v, drawingTime);
                }
            } finally {
                drawingLifted = false;
            }
        }

        @Override
        protected void onMeasure(int widthSpec, int heightSpec) {
            int w = Math.max(contentWidth, MeasureSpec.getSize(widthSpec));
            int h = Math.max(contentHeight, MeasureSpec.getSize(heightSpec));
            super.onMeasure(MeasureSpec.makeMeasureSpec(w, MeasureSpec.EXACTLY), MeasureSpec.makeMeasureSpec(h, MeasureSpec.EXACTLY));
        }
    }

    /** The native scroll view. */
    ViewGroup scroller() {
        return scroller;
    }

    /** The table's rows this view scrolls, drawn in a box under it ({@link Box#rowsLayer}), or null. */
    private Box rowsUnder() {
        if (horizontal || !(getParent() instanceof ViewGroup)) return null;
        ViewGroup parent = (ViewGroup) getParent();
        for (int i = parent.indexOfChild(this) - 1; i >= 0; i--) {
            View v = parent.getChildAt(i);
            if (v instanceof Box && ((Box) v).rowsScroll() == this && v.getVisibility() == VISIBLE) return (Box) v;
        }
        return null;
    }

    /** A finger that explores for a screen reader reads the rows under this view, which take no touch themselves. */
    @Override
    protected boolean dispatchHoverEvent(MotionEvent e) {
        return !(Box.explores(e) && rowsUnder() != null) && super.dispatchHoverEvent(e);
    }

    ScrollBox(Context context, Mounter mounter, int id) {
        super(context);
        this.mounter = mounter;
        this.id = id;
        setBackground(decor);
        content = new Content(context, mounter, id);
        spinner = new ProgressBar(context);
        spinner.setIndeterminate(true);
        spinner.setVisibility(GONE);
        float d = mounter.density;
        int size = Math.round(DISC * d);
        int padding = Math.round(DISC_PADDING * d);
        disc.setShape(android.graphics.drawable.GradientDrawable.OVAL);
        spinner.setBackground(disc);
        spinner.setPadding(padding, padding, padding, padding);
        // Raised above the content (drawn and touched over it), as Material's indicator is.
        spinner.setElevation(DISC_ELEVATION * d);
        addView(spinner, new LayoutParams(size, size, android.view.Gravity.CENTER_HORIZONTAL | android.view.Gravity.TOP));
        content.addOnLayoutChangeListener((v, l, t, r, b, ol, ot, or, ob) -> {
            payOwed();
            // The scroll range changed: the fades follow. A child laid out
            // again does not draw its parent again by itself.
            if (fading) scroller.invalidate();
        });
        build();
    }

    @Override
    public int nodeId() {
        return id;
    }

    @Override
    public void onVisibilityAggregated(boolean isVisible) {
        super.onVisibilityAggregated(isVisible);
        mounter.keyframeVisibility(id, isVisible);
    }

    private void build() {
        if (scroller != null) {
            scroller.removeView(content);
            removeView(scroller);
            if (scroller instanceof ZScroll) {
                content.setScaleX(1);
                content.setScaleY(1);
                content.setTranslationX(0);
                content.setTranslationY(0);
                mounter.zoom(id, 1);
            }
        }
        // The new one has no edge effect yet, and a zoomed one never.
        stretching = false;
        scroller = zooms ? new ZScroll(getContext()) : horizontal ? new HScroll(getContext()) : new VScroll(getContext());
        scroller.setOverScrollMode(bounces ? OVER_SCROLL_IF_CONTENT_SCROLLS : OVER_SCROLL_NEVER);
        scroller.setPadding(insetLeft, insetTop, insetRight, insetBottom + keyboardPadding);
        scroller.setClipToPadding(false);
        scroller.setClipChildren(false);
        // A scroll view inside another one scrolls first, then hands the
        // rest to its parent (else the parent takes every drag along its axis).
        scroller.setNestedScrollingEnabled(true);
        scroller.setVerticalScrollBarEnabled(!horizontal);
        scroller.setHorizontalScrollBarEnabled(horizontal);
        scroller.addView(content, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        // The view or its content changed size: scroll what was clamped.
        scroller.addOnLayoutChangeListener((v, l, t, r, b, ol, ot, or, ob) -> {
            payOwed();
            if (fading) v.invalidate();
        });
        scroller.setOnScrollChangeListener((v, x, y, ox, oy) -> {
            // Layout may clamp against a mixture of old and new pixel
            // sizes. Report only after restoring the logical offset.
            if (rescaling) return;
            if (stickyCells.length > 0) pinSticky();
            if (dispatching && touching && !dragging) {
                dragging = true;
                // The scroll view takes the touches from JS responders.
                mounter.cancelTouches();
                // Caught while gliding: the glide ended.
                if (momentum) emit(Native.MOMENTUM_END);
                momentum = false;
                emit(Native.SCROLL_DRAG_START);
            }
            float d = mounter.density;
            mounter.scroll(id, x / d, y / d, applied);
            removeCallbacks(settled);
            postDelayed(settled, 120);
            if (x != ox || y != oy) for (NshScrollListener l : hostListeners) l.onScroll(x, y, x - ox, y - oy);
            if (y != oy && headerScrollListener != null) headerScrollListener.accept(y);
        });
        addView(scroller, 0, new LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT));
        // Built again after this view was placed (its axis changed): Box.place
        // runs only for a new frame, so nothing lays the new scroll view out
        // and it stays zero-sized, hiding the content. Place it now.
        if (getWidth() > 0 && getHeight() > 0) {
            scroller.measure(MeasureSpec.makeMeasureSpec(getWidth(), MeasureSpec.EXACTLY), MeasureSpec.makeMeasureSpec(getHeight(), MeasureSpec.EXACTLY));
            scroller.layout(0, 0, getWidth(), getHeight());
        }
    }

    void configure(boolean horizontal, boolean indicator, int dismissMode) {
        if (horizontal != this.horizontal) {
            this.horizontal = horizontal;
            build();
        }
        scroller.setVerticalScrollBarEnabled(indicator && !horizontal);
        scroller.setHorizontalScrollBarEnabled(indicator && horizontal);
        this.dismissMode = dismissMode;
        if (stickyCells.length > 0) pinSticky();
    }

    void setContentSize(int width, int height) {
        if (rescaling) {
            rescaledContent = true;
            requestLayout();
        }
        int oldWidth = content.contentWidth, oldHeight = content.contentHeight;
        content.contentWidth = width;
        content.contentHeight = height;
        if (scroller instanceof ZScroll) {
            // Exactly the core's size: the zoom scales it.
            ((ZScroll) scroller).placeContent();
        } else {
            // Sized right away: scrolling in the same batch (anchoring, a
            // jump to an item) is clamped to the content's current size.
            int w = Math.max(width, scroller.getWidth()), h = Math.max(height, scroller.getHeight());
            content.measure(MeasureSpec.makeMeasureSpec(w, MeasureSpec.EXACTLY), MeasureSpec.makeMeasureSpec(h, MeasureSpec.EXACTLY));
            content.layout(0, 0, w, h);
            content.requestLayout();
            if (height < oldHeight) oweShrinking();
        }
        if (width != oldWidth || height != oldHeight) {
            for (NshScrollListener l : hostListeners) l.onContentSizeChange(hostContentWidth(), hostContentHeight());
        }
    }

    /** Sticky cells: node ids and their travel (px), from `StickyCells`. */
    private int[] stickyCells = new int[0];
    private float[] stickyStart = new float[0], stickyEnd = new float[0];
    private boolean[] stickyPinned = new boolean[0];
    /** Marked by {@link Mounter} during a batch so {@link #frontSticky} runs once at its end. */
    boolean stickyDirty;

    void setSticky(int[] cells, float[] start, float[] end, boolean[] pinned) {
        for (int old : stickyCells) {
            boolean kept = false;
            for (int c : cells) kept |= c == old;
            View v = mounter.view(old);
            if (!kept && v != null) {
                v.setTranslationX(0);
                v.setTranslationY(0);
            }
            if (!kept && mounter.stickyHosts.get(old) == this) mounter.stickyHosts.remove(old);
            mounter.forgetStickyOffset(old);
        }
        // A cell may be in a list in this scroll view's viewport: its
        // animated offset finds this scroll view. Its offset is forgotten:
        // the outputs after the batch bring back the ones still animated,
        // so a cell whose offset became a number no longer adds the old one.
        for (int c : cells) {
            mounter.stickyHosts.put(c, this);
            mounter.forgetStickyOffset(c);
        }
        stickyCells = cells;
        stickyStart = start;
        stickyEnd = end;
        stickyPinned = pinned;
        lift();
        pinSticky();
    }

    /**
     * This scroll view is deleted: its sticky cells stop pointing at it, so the mounter's maps no
     * longer keep it (and its scroller, content and spinner) alive (#6028). A cell another scroll
     * view took over keeps its entries.
     */
    void forgetSticky() {
        for (int c : stickyCells) {
            if (mounter.stickyHosts.get(c) != this) continue;
            mounter.stickyHosts.remove(c);
            mounter.forgetStickyOffset(c);
        }
        stickyCells = new int[0];
        stickyStart = new float[0];
        stickyEnd = new float[0];
        stickyPinned = new boolean[0];
    }

    /** Keeps sticky cells above the others (also after new cells arrive). */
    void frontSticky() {
        stickyDirty = false;
        int n = stickyCells.length;
        if (n == 0) return;
        int count = content.getChildCount();
        if (count <= 1) return;
        View[] direct = new View[n];
        int directCount = 0;
        for (int c : stickyCells) {
            View v = mounter.view(c);
            if (v != null && v.getParent() == content) direct[directCount++] = v;
        }
        if (directCount == 0) return;
        int start = count - directCount;
        boolean alreadyAtEnd = start >= 0;
        for (int i = 0; alreadyAtEnd && i < directCount; i++) {
            if (content.getChildAt(start + i) != direct[i]) alreadyAtEnd = false;
        }
        if (alreadyAtEnd) return;
        for (int i = 0; i < directCount; i++) {
            direct[i].bringToFront();
        }
    }

    boolean hasSticky() {
        return stickyCells.length > 0;
    }

    /** Moves the sticky cells with the scroll offset (and their animated offsets). */
    void pinSticky() {
        float offset = horizontal ? scroller.getScrollX() : scroller.getScrollY();
        for (int i = 0; i < stickyCells.length; i++) {
            View v = mounter.view(stickyCells[i]);
            if (v == null) continue;
            if (stickyPinned[i]) {
                v.setTranslationX(scroller.getScrollX() - insetLeft);
                v.setTranslationY(scroller.getScrollY() - insetTop - scroller.getTranslationY());
                Skew.moved(v);
                continue;
            }
            float extra = mounter.stickyOffset(stickyCells[i]);
            float travel = stickyEnd[i] - stickyStart[i];
            float t = Math.max(Math.min(travel, 0), Math.min(Math.max(travel, 0), offset + extra - stickyStart[i]));
            if (horizontal) v.setTranslationX(t); else v.setTranslationY(t);
            Skew.moved(v);
        }
    }

    /** Room below the content (keyboard avoidance), under `contentInset`. */
    void setContentPaddingBottom(int px) {
        keyboardPadding = px;
        scroller.setPadding(insetLeft, insetTop, insetRight, insetBottom + keyboardPadding);
        if (fading) scroller.invalidate();
    }

    /** `ScrollBehavior` (lengths in dp). */
    void setBehavior(boolean paging, float snapInterval, float[] snapOffsets, int snapAlignment, float deceleration,
            boolean enabled, boolean bounces, float top, float right, float bottom, float left, int keyboardTaps,
            boolean oneStep) {
        this.paging = paging;
        this.snapInterval = snapInterval;
        this.snapOffsets = snapOffsets;
        this.snapAlignment = snapAlignment;
        this.deceleration = deceleration;
        this.enabled = enabled;
        this.bounces = bounces;
        this.keyboardTaps = keyboardTaps;
        this.oneStep = oneStep;
        float d = mounter.density;
        insetTop = Math.round(top * d);
        insetRight = Math.round(right * d);
        insetBottom = Math.round(bottom * d);
        insetLeft = Math.round(left * d);
        scroller.setOverScrollMode(bounces ? OVER_SCROLL_IF_CONTENT_SCROLLS : OVER_SCROLL_NEVER);
        scroller.setPadding(insetLeft, insetTop, insetRight, insetBottom + keyboardPadding);
        if (fading) scroller.invalidate();
        if (stickyCells.length > 0) pinSticky();
    }

    // `fadingEdgeLength` (px), along the axis: start at the top (left), end at the bottom (right).
    private float fadeStart, fadeEnd;
    private boolean fading;
    /** The fades being drawn ({@link FadingEdges#edges}). */
    private final float[] fades = new float[4];
    /**
     * Fades the content out towards an edge, as the platform's fading edges do: drawn over it with DST_OUT, so the
     * content keeps {@code 1 - alpha}. A unit gradient from opaque to clear, placed by its matrix at each edge.
     */
    private final android.graphics.Paint fadePaint = new android.graphics.Paint();
    private final android.graphics.Matrix fadeMatrix = new android.graphics.Matrix();
    private final float[] fadeValues = new float[9];

    /** `fadingEdgeLength` (dp). */
    void setFadingEdge(float start, float end) {
        float d = mounter.density;
        float s = Math.max(0, start * d), e = Math.max(0, end * d);
        if (s == fadeStart && e == fadeEnd) return;
        fadeStart = s;
        fadeEnd = e;
        boolean was = fading;
        fading = s > 0 || e > 0;
        if (fading && fadePaint.getShader() == null) {
            fadePaint.setShader(new android.graphics.LinearGradient(0, 0, 0, 1, 0xFF000000, 0,
                    android.graphics.Shader.TileMode.CLAMP));
            fadePaint.setXfermode(new android.graphics.PorterDuffXfermode(android.graphics.PorterDuff.Mode.DST_OUT));
        }
        if (fading != was) lift();
        scroller.invalidate();
    }

    /**
     * Takes the built-in scroll bar out of the content's own drawing while the content fades
     * ({@link Content#lifted}): the core pins it as a sticky cell, a child of the content, and the fade is for the
     * content only.
     */
    private void lift() {
        View[] lifted = Content.NONE;
        if (fading && stickyCells.length > 0) {
            int n = 0;
            View[] found = new View[stickyCells.length];
            for (int i = 0; i < stickyCells.length; i++) {
                View v = stickyPinned[i] ? mounter.view(stickyCells[i]) : null;
                if (v != null && v.getParent() == content) found[n++] = v;
            }
            lifted = java.util.Arrays.copyOf(found, n);
        }
        if (java.util.Arrays.equals(lifted, content.lifted)) return;
        content.lifted = lifted;
        // Its display list is drawn again without them (or with them).
        content.invalidate();
        scroller.invalidate();
    }

    /** The scroller draws itself, not into a backdrop's picture. */
    private boolean drawing;
    /**
     * Whether the scroller's edge effect showed as it was last drawn: held past an end, or going back from there. The
     * platform has no way to ask, but asks for the next frame while it draws the effect, and for nothing else then.
     */
    private boolean stretching;

    /** Whether the scroller shows stretched, which only its render node does ({@link #inPicture}). */
    boolean stretching() {
        return stretching;
    }

    /**
     * Whether `canvas` is a backdrop's picture ({@link Backdrop#recording} in software). Android 12's stretch
     * ({@link android.widget.EdgeEffect}) draws only into a render node's canvas: drawn anywhere else it ends
     * itself, so a blur over the scroll view recording it each frame would snap a held overscroll back (#7323).
     */
    private static boolean inPicture(Canvas canvas) {
        // Backdrop needs API 31; checking first keeps older systems from loading it.
        return Build.VERSION.SDK_INT >= 31 && Backdrop.recording && !canvas.isHardwareAccelerated();
    }

    /**
     * Draws scroll view {@code v} as {@code View.draw} does (its background, its children: {@code children}, its
     * scroll bars), leaving out the edge effects {@code ScrollView.draw} adds after it: a picture cannot show the
     * stretch anyway, and drawing it there ends it ({@link #inPicture}). A backdrop over a scroll view that shows
     * stretched uses no picture, but for the frame the stretch starts on ({@link #stretching}).
     */
    private static void drawWithoutEdgeEffects(View v, Canvas canvas, Runnable children) {
        android.graphics.drawable.Drawable background = v.getBackground();
        if (background != null) {
            background.setBounds(0, 0, v.getWidth(), v.getHeight());
            int save = canvas.save();
            canvas.translate(v.getScrollX(), v.getScrollY());
            background.draw(canvas);
            canvas.restoreToCount(save);
        }
        children.run();
        v.onDrawForeground(canvas);
    }

    /**
     * Draws the children of scroll view {@code v} (its content: {@code children}) faded towards the ends of its
     * axis that have content beyond them, by {@code range} (px) the furthest it scrolls. The fades sit at the
     * view's own edges, not at the paddings that hold `contentInset`, and the canvas is in its scrolled
     * coordinates. The scroll bars and the edge effect are drawn after this, unfaded, and so is the built-in bar,
     * drawn here after the fade.
     */
    private void drawFaded(View v, Canvas canvas, int range, Runnable children) {
        if (!fading) {
            children.run();
            return;
        }
        int x = v.getScrollX(), y = v.getScrollY(), w = v.getWidth(), h = v.getHeight();
        // A mirrored list is drawn flipped: its left is at the right here.
        boolean flip = mounter.mirrored(id);
        FadingEdges.edges(flip ? fadeEnd : fadeStart, flip ? fadeStart : fadeEnd, horizontal ? w : h, range, horizontal ? x : y, fades);
        boolean start = FadingEdges.visible(fades, FadingEdges.START_LENGTH);
        boolean end = FadingEdges.visible(fades, FadingEdges.END_LENGTH);
        if (start || end) {
            int save = canvas.saveLayer(x, y, x + w, y + h, null);
            children.run();
            if (start) drawFade(canvas, x, y, w, h, fades[FadingEdges.START_LENGTH], fades[FadingEdges.START_STRENGTH], false);
            if (end) drawFade(canvas, x, y, w, h, fades[FadingEdges.END_LENGTH], fades[FadingEdges.END_STRENGTH], true);
            canvas.restoreToCount(save);
        } else {
            children.run();
        }
        if (content.lifted.length > 0 && content.getParent() == v) {
            int save = canvas.save();
            canvas.translate(content.getLeft(), content.getTop());
            android.graphics.Matrix m = Skew.matrix(content);
            if (!m.isIdentity()) canvas.concat(m);
            content.drawLifted(canvas, v.getDrawingTime());
            canvas.restoreToCount(save);
        }
    }

    /** One fade, {@code length} long at the start or the end of the viewport {@code (x, y, w, h)}. */
    private void drawFade(Canvas canvas, int x, int y, int w, int h, float length, float strength, boolean atEnd) {
        // The gradient runs from opaque at 0 to clear at 1 along its y; the matrix puts 0 at the edge and 1
        // `length` in (across, for a horizontal view).
        float edge = horizontal ? (atEnd ? x + w : x) : (atEnd ? y + h : y);
        float along = atEnd ? -length : length;
        java.util.Arrays.fill(fadeValues, 0);
        if (horizontal) {
            fadeValues[android.graphics.Matrix.MSKEW_X] = along;
            fadeValues[android.graphics.Matrix.MTRANS_X] = edge;
            fadeValues[android.graphics.Matrix.MSKEW_Y] = 1;
        } else {
            fadeValues[android.graphics.Matrix.MSCALE_X] = 1;
            fadeValues[android.graphics.Matrix.MSCALE_Y] = along;
            fadeValues[android.graphics.Matrix.MTRANS_Y] = edge;
        }
        fadeValues[android.graphics.Matrix.MPERSP_2] = 1;
        fadeMatrix.setValues(fadeValues);
        fadePaint.getShader().setLocalMatrix(fadeMatrix);
        // The content keeps `1 - strength` at the edge, growing to whole `length` in.
        fadePaint.setAlpha(Math.round(strength * 255));
        if (horizontal) {
            float from = atEnd ? x + w - length : x;
            canvas.drawRect(from, y, from + length, y + h, fadePaint);
        } else {
            float from = atEnd ? y + h - length : y;
            canvas.drawRect(x, from, x + w, from + length, fadePaint);
        }
    }

    /** `scrollbarInset` (dp). */
    void setBarInset(float top, float right, float bottom, float left) {
        float d = mounter.density;
        int t = Math.round(top * d), r = Math.round(right * d), b = Math.round(bottom * d), l = Math.round(left * d);
        if (t == barTop && r == barRight && b == barBottom && l == barLeft) return;
        barTop = t;
        barRight = r;
        barBottom = b;
        barLeft = l;
        barSet = t != 0 || r != 0 || b != 0 || l != 0;
        scroller.invalidate();
    }

    /**
     * Moves the platform's scroll bar of {@code v} from the track its paddings leave (`contentInset` and the
     * keyboard's room) to the one `scrollbarInset` leaves, by mapping the canvas along the bar's axis and
     * shifting it across, so that the bar keeps the platform's look and behavior. Returns the save count to
     * restore after drawing the bars, or -1 when the tracks are the same.
     *
     * <p>The mapping scales the thumb along the axis too, its ends included; the inset is small next to the
     * track, so the difference is too.
     */
    private int insetBars(View v, Canvas canvas, boolean horizontal) {
        if (!barSet) return -1;
        int padStart = horizontal ? v.getPaddingLeft() : v.getPaddingTop();
        int padEnd = horizontal ? v.getPaddingRight() : v.getPaddingBottom();
        int start = horizontal ? barLeft : barTop;
        int end = horizontal ? barRight : barBottom + keyboardPadding;
        // How far to move the bar across, towards the content: the horizontal bar sits at the bottom, the vertical
        // one on the side the platform puts it (the left in a right-to-left layout).
        int shift;
        if (horizontal) {
            shift = v.getPaddingBottom() - (barBottom + keyboardPadding);
        } else if (barOnLeft(v)) {
            shift = barLeft - v.getPaddingLeft();
        } else {
            shift = v.getPaddingRight() - barRight;
        }
        if (padStart == start && padEnd == end && shift == 0) return -1;
        int length = horizontal ? v.getWidth() : v.getHeight();
        float from = length - padStart - padEnd, to = length - start - end;
        int save = canvas.save();
        if (from <= 0 || to <= 0) {
            // No room for it between the insets.
            canvas.clipRect(0, 0, 0, 0);
            return save;
        }
        float k = to / from;
        if (horizontal) {
            int x = v.getScrollX();
            canvas.translate(x + start, shift);
            canvas.scale(k, 1);
            canvas.translate(-(x + padStart), 0);
        } else {
            int y = v.getScrollY();
            canvas.translate(shift, y + start);
            canvas.scale(1, k);
            canvas.translate(0, -(y + padStart));
        }
        return save;
    }

    /** Whether the platform draws the vertical scroll bar of {@code v} on its left, as it does by default when RTL. */
    private static boolean barOnLeft(View v) {
        int position = v.getVerticalScrollbarPosition();
        if (position == View.SCROLLBAR_POSITION_DEFAULT) {
            return v.getLayoutDirection() == View.LAYOUT_DIRECTION_RTL;
        }
        return position == View.SCROLLBAR_POSITION_LEFT;
    }

    // --- Paging and snapping ---------------------------------------------

    private boolean snaps() {
        return paging || snapInterval > 0 || snapOffsets.length > 0;
    }

    /** The scroll view's own fling (px/s): snaps instead when snapping. */
    private boolean fling(int velocity) {
        flung = true;
        if (!snaps()) return false;
        snap(velocity);
        return true;
    }

    /** Whether this view took the DOWN of the touch that went down at {@code downTime}. */
    boolean took(long downTime) {
        return this.downTime == downTime;
    }

    /** Whether a drag by ({@code dx}, {@code dy}) px along this view's axis has content to move. */
    boolean scrolls(float dx, float dy) {
        if (scroller == null || !enabled) return false;
        if (horizontal) return Math.abs(dx) > Math.abs(dy) && scroller.canScrollHorizontally(dx < 0 ? 1 : -1);
        return Math.abs(dy) > Math.abs(dx) && scroller.canScrollVertically(dy < 0 ? 1 : -1);
    }

    /** Glides to the snap point for a release at {@code velocity} (px/s). */
    private void snap(int velocity) {
        if (scroller instanceof ZScroll) return;
        float d = mounter.density;
        boolean h = horizontal;
        float offset = (h ? scroller.getScrollX() : scroller.getScrollY()) / d;
        float viewport = (h ? scroller.getWidth() : scroller.getHeight()) / d;
        float length = (h ? content.getWidth() + scroller.getPaddingLeft() + scroller.getPaddingRight()
                : content.getHeight() + scroller.getPaddingTop() + scroller.getPaddingBottom()) / d;
        float v = velocity / d / 1000f;
        // Where UIKit's deceleration would glide (velocity kept per ms).
        float rate = deceleration > 0 ? deceleration : (snapInterval > 0 || snapOffsets.length > 0) ? 0.99f : 0.998f;
        float projected = offset + v * rate / (1 - rate);
        float target = snapTarget(offset, projected, v, viewport, length);
        int px = Math.round(target * d);
        if (scroller instanceof ScrollView) ((ScrollView) scroller).smoothScrollTo(0, px);
        else ((HorizontalScrollView) scroller).smoothScrollTo(px, 0);
    }

    /** `ScrollBehavior::snap_target` (nsh-core), in dp. */
    private float snapTarget(float offset, float projected, float velocity, float viewport, float content) {
        float max = Math.max(0, content - viewport);
        float[] points;
        if (snapInterval > 0) {
            float shift = snapAlignment == 1 ? (viewport - snapInterval) / 2 : snapAlignment == 2 ? viewport - snapInterval : 0;
            int n = (int) Math.max(0, Math.ceil((max + shift) / snapInterval));
            points = new float[n + 1];
            for (int i = 0; i <= n; i++) points[i] = Math.max(0, Math.min(max, i * snapInterval - shift));
        } else if (snapOffsets.length > 0) {
            points = new float[snapOffsets.length];
            for (int i = 0; i < points.length; i++) points[i] = Math.max(0, Math.min(max, snapOffsets[i]));
        } else {
            float page = Math.max(1, viewport);
            int n = (int) Math.ceil(max / page);
            points = new float[n + 1];
            for (int i = 0; i <= n; i++) points[i] = Math.min(max, i * page);
        }
        final float slow = 0.3f; // dp per ms: slower releases settle at the nearest point
        boolean step = oneStep || (paging && snapInterval <= 0 && snapOffsets.length == 0);
        float from = step ? offset : projected;
        Float target = null;
        if (velocity > slow) {
            for (float p : points) {
                if (step ? p > from + 0.5f : p >= from - 0.5f) { target = p; break; }
            }
        } else if (velocity < -slow) {
            for (int i = points.length - 1; i >= 0; i--) {
                float p = points[i];
                if (step ? p < from - 0.5f : p <= from + 0.5f) { target = p; break; }
            }
        } else {
            for (float p : points) {
                if (target == null || Math.abs(p - from) < Math.abs(target - from)) target = p;
            }
        }
        return target != null ? target : velocity > 0 ? max : 0;
    }

    /** The platform scroll views, with `scrollable` and snapping. */
    private final class VScroll extends ScrollView {
        /** Its flings ({@link Glide}). */
        final Glide glide;
        /** The sheet around the scroll that took this down, if it shares the drag. */
        private Box sheet;
        private float sheetDownX, sheetDownY, sheetStartY, sheetDragY, sheetVelocity;
        private boolean sheetScrollStarted, sheetMoved, sheetTookTail;

        VScroll(Context context) {
            super(context);
            glide = new Glide(context);
        }

        boolean scrollsRows() {
            return rowsUnder() != null;
        }

        /** The rows it scrolls, drawn under it, come before its own children (none that is read, in a table). */
        @Override
        public void addChildrenForAccessibility(java.util.ArrayList<View> out) {
            Box rows = rowsUnder();
            if (rows != null) out.add(rows);
            super.addChildrenForAccessibility(out);
        }

        @Override
        public void requestDisallowInterceptTouchEvent(boolean disallow) {
            childClaimed = disallow;
            super.requestDisallowInterceptTouchEvent(disallow);
        }

        private Box findSheet() {
            for (ViewParent p = ScrollBox.this.getParent(); p instanceof View; p = p.getParent()) {
                if (p instanceof ScrollBox) break;
                if (p instanceof Box && ((Box) p).sharesSheetScroll()) return (Box) p;
            }
            return null;
        }

        private void startSheetTouch(MotionEvent e) {
            sheet = enabled && !jsBlocked && !gateBlocked ? findSheet() : null;
            sheetDownX = e.getRawX();
            sheetDownY = e.getRawY();
            sheetScrollStarted = sheetMoved = sheetTookTail = false;
            sheetVelocity = 0;
        }

        private void endSheetTouch(boolean cancelled) {
            Box panel = sheet;
            sheet = null;
            if (sheetMoved && panel != null && panel.isAttachedToWindow()) {
                mounter.pan(panel.nodeId(), cancelled ? 3 : 2, 0, sheetDragY / mounter.density,
                        0, sheetVelocity, panel, sheetDownX, sheetDownY);
            }
        }

        @Override
        public boolean dispatchTouchEvent(MotionEvent e) {
            int action = e.getActionMasked();
            if (action == MotionEvent.ACTION_DOWN) startSheetTouch(e);
            // A touch ends a glide, as it ends the platform's fling, and is a drag rather than a tap on what is under
            // it: the platform decides that from its own scroller, which a zero fling sets running (as `stop`)
            if (action == MotionEvent.ACTION_DOWN && glide.running()) {
                glide.stop();
                super.fling(0);
            }
            if (!claim(this, e)) {
                boolean handled = super.dispatchTouchEvent(e);
                if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) {
                    endSheetTouch(action == MotionEvent.ACTION_CANCEL);
                }
                return handled;
            }
            // Handed over: the platform scroll view would start its own drag on this move and ask the
            // views around not to intercept again, so it ends its touch here.
            MotionEvent cancel = MotionEvent.obtain(e);
            cancel.setAction(MotionEvent.ACTION_CANCEL);
            super.dispatchTouchEvent(cancel);
            cancel.recycle();
            endSheetTouch(true);
            return false;
        }

        @Override
        public boolean onInterceptTouchEvent(MotionEvent e) {
            boolean intercept = enabled && !jsBlocked && !gateBlocked && super.onInterceptTouchEvent(e);
            if (sheet != null && intercept) sheetScrollStarted = true;
            return intercept;
        }

        @SuppressLint("ClickableViewAccessibility")
        @Override
        public boolean onTouchEvent(MotionEvent e) {
            if (!enabled || jsBlocked || gateBlocked) return false;
            // When the scroll itself took DOWN, Android skips interception on MOVE. Start its
            // drag past slop before pre-scroll can consume a whole delta on the sheet's behalf.
            if (sheet != null && owning && !sheetScrollStarted && e.getActionMasked() == MotionEvent.ACTION_MOVE) {
                sheetScrollStarted = super.onInterceptTouchEvent(e);
            }
            boolean up = beforeTouch(e);
            boolean handled = super.onTouchEvent(e);
            if (up) released();
            return handled;
        }

        @Override
        public boolean dispatchNestedPreScroll(int dx, int dy, int[] consumed, int[] offsetInWindow) {
            Box panel = sheet;
            if (panel != null && offsetInWindow != null) offsetInWindow[0] = offsetInWindow[1] = 0;
            if (panel == null || !owning || dy == 0 || consumed == null || !panel.sharesSheetScroll()) {
                return super.dispatchNestedPreScroll(dx, dy, consumed, offsetInWindow);
            }
            float before = panel.getTranslationY();
            // Up expands the panel first. Down spends the scroll offset first, even if one MOVE
            // crosses the top; the rest of that same delta belongs to the panel.
            int take = dy > 0 ? Math.min(dy, Math.max(0, Math.round(before)))
                    : Math.min(0, dy + Math.max(0, getScrollY()));
            sheetTookTail = take != 0 && (dy < 0 || take == dy);
            if (take == 0) return super.dispatchNestedPreScroll(dx, dy, consumed, offsetInWindow);

            if (offsetInWindow != null) getLocationInWindow(offsetInWindow);
            int x = offsetInWindow == null ? 0 : offsetInWindow[0];
            int y = offsetInWindow == null ? 0 : offsetInWindow[1];
            if (!sheetMoved) sheetStartY = before;
            sheetDragY = Math.max(0, Math.min(panel.getHeight(), before - take)) - sheetStartY;
            mounter.pan(panel.nodeId(), sheetMoved ? 1 : 0, 0, sheetDragY / mounter.density,
                    0, 0, panel, sheetDownX, sheetDownY);
            sheetMoved = true;
            consumed[0] = 0;
            // The sheet's graph can clamp at the smallest detent. Spend only its visible motion.
            int moved = Math.round(before - panel.getTranslationY());
            consumed[1] = take > 0 ? Math.max(0, Math.min(take, moved)) : Math.min(0, Math.max(take, moved));
            if (offsetInWindow != null) {
                // ScrollView uses the offset to keep its motion and velocity in window coordinates.
                getLocationInWindow(offsetInWindow);
                offsetInWindow[0] -= x;
                offsetInWindow[1] -= y;
            }
            return true;
        }

        @Override
        public boolean dispatchNestedPreFling(float velocityX, float velocityY) {
            if (sheet != null && sheetMoved && sheetTookTail && sheet.sharesSheetScroll()) {
                // This is the finger's release velocity, for the existing pan settle. No scroll
                // fling starts here, and a scroll's own glide never drives the panel.
                sheetVelocity = -velocityY / mounter.density;
                return true;
            }
            return super.dispatchNestedPreFling(velocityX, velocityY);
        }

        @Override
        public void fling(int velocity) {
            if (ScrollBox.this.fling(velocity) || getChildCount() == 0) return;
            int height = getHeight() - getPaddingBottom() - getPaddingTop();
            glide.start(getScrollY(), velocity, getChildAt(0).getHeight() - height, bounces);
            postInvalidateOnAnimation();
        }

        @Override
        public void computeScroll() {
            super.computeScroll();
            int y = glide.step(getScrollY());
            if (y != Integer.MIN_VALUE) {
                scrollTo(getScrollX(), y);
                if (glide.consumed(y, getScrollY())) postInvalidateOnAnimation();
                // Run into the end: the platform's fling takes the velocity left, from the end, into its
                // edge effect (the stretch, the glow before Android 12), as its own fling does
                int left = glide.absorb(getScrollY());
                if (left != 0) super.fling(left);
            }
        }

        @Override
        protected boolean overScrollBy(int deltaX, int deltaY, int scrollX, int scrollY, int scrollRangeX,
                int scrollRangeY, int maxOverScrollX, int maxOverScrollY, boolean isTouchEvent) {
            // The platform fling moves the content past the end by the overfling distance and springs it back, on top
            // of the edge effect: a bump, and a drag starting during it jumps by the overshoot. At the end only the
            // edge effect shows, as in NestedScrollView: computeScroll still absorbs into it, from the scroller's
            // position, and the clamp ends the fling
            return super.overScrollBy(deltaX, deltaY, scrollX, scrollY, scrollRangeX, scrollRangeY, 0, 0, isTouchEvent);
        }

        void stop() {
            glide.stop();
            // Bypass snapping: a zero-velocity native fling replaces the
            // previous scroller animation at its current position.
            super.fling(0);
        }

        @Override
        public void draw(Canvas canvas) {
            if (inPicture(canvas)) {
                drawWithoutEdgeEffects(this, canvas, () -> dispatchDraw(canvas));
            } else {
                drawing = true;
                stretching = false;
                super.draw(canvas);
                drawing = false;
            }
            frames++;
        }

        @Override
        public void postInvalidateOnAnimation() {
            if (drawing) stretching = true;
            super.postInvalidateOnAnimation();
        }

        @Override
        protected void dispatchDraw(Canvas canvas) {
            int range = getChildCount() == 0 ? 0
                    : Math.max(0, getChildAt(0).getHeight() - (getHeight() - getPaddingTop() - getPaddingBottom()));
            drawFaded(this, canvas, range, () -> super.dispatchDraw(canvas));
        }

        @Override
        public void onDrawForeground(Canvas canvas) {
            int save = insetBars(this, canvas, false);
            super.onDrawForeground(canvas);
            if (save >= 0) canvas.restoreToCount(save);
        }
    }

    private final class HScroll extends HorizontalScrollView {
        /** Its flings ({@link Glide}). */
        final Glide glide;

        HScroll(Context context) {
            super(context);
            glide = new Glide(context);
        }

        /**
         * One that scrolls the columns of rows drawn beside it ({@link #rowsUnder}) holds nothing to read: no stop,
         * though services still scroll it.
         */
        @Override
        public void onInitializeAccessibilityNodeInfo(android.view.accessibility.AccessibilityNodeInfo info) {
            super.onInitializeAccessibilityNodeInfo(info);
            for (ViewParent p = getParent(); p != null; p = p.getParent()) {
                if (!(p instanceof VScroll)) continue;
                if (((VScroll) p).scrollsRows()) info.setFocusable(false);
                return;
            }
        }

        @Override
        public void requestDisallowInterceptTouchEvent(boolean disallow) {
            childClaimed = disallow;
            super.requestDisallowInterceptTouchEvent(disallow);
        }

        @Override
        public boolean dispatchTouchEvent(MotionEvent e) {
            // A touch ends a glide, as it ends the platform's fling, and is a drag rather than a tap on what is under
            // it: the platform decides that from its own scroller, which a zero fling sets running (as `stop`)
            if (e.getActionMasked() == MotionEvent.ACTION_DOWN && glide.running()) {
                glide.stop();
                super.fling(0);
            }
            if (!claim(this, e)) return super.dispatchTouchEvent(e);
            // Handed over: the platform scroll view would start its own drag on this move and ask the
            // views around not to intercept again, so it ends its touch here.
            MotionEvent cancel = MotionEvent.obtain(e);
            cancel.setAction(MotionEvent.ACTION_CANCEL);
            super.dispatchTouchEvent(cancel);
            cancel.recycle();
            return false;
        }

        @Override
        public boolean onInterceptTouchEvent(MotionEvent e) {
            return enabled && !jsBlocked && !gateBlocked && super.onInterceptTouchEvent(e);
        }

        @SuppressLint("ClickableViewAccessibility")
        @Override
        public boolean onTouchEvent(MotionEvent e) {
            if (!enabled || jsBlocked || gateBlocked) return false;
            boolean up = beforeTouch(e);
            boolean handled = super.onTouchEvent(e);
            if (up) released();
            return handled;
        }

        @Override
        public void fling(int velocity) {
            if (ScrollBox.this.fling(velocity) || getChildCount() == 0) return;
            int width = getWidth() - getPaddingRight() - getPaddingLeft();
            glide.start(getScrollX(), velocity, getChildAt(0).getWidth() - width, bounces);
            postInvalidateOnAnimation();
        }

        @Override
        public void computeScroll() {
            super.computeScroll();
            int x = glide.step(getScrollX());
            if (x != Integer.MIN_VALUE) {
                scrollTo(x, getScrollY());
                if (glide.consumed(x, getScrollX())) postInvalidateOnAnimation();
                // Run into the end: the platform's fling takes the velocity left, from the end, into its
                // edge effect (the stretch, the glow before Android 12), as its own fling does
                int left = glide.absorb(getScrollX());
                if (left != 0) super.fling(left);
            }
        }

        @Override
        protected boolean overScrollBy(int deltaX, int deltaY, int scrollX, int scrollY, int scrollRangeX,
                int scrollRangeY, int maxOverScrollX, int maxOverScrollY, boolean isTouchEvent) {
            // As VScroll.overScrollBy: the edge effect alone at the end, no overfling
            return super.overScrollBy(deltaX, deltaY, scrollX, scrollY, scrollRangeX, scrollRangeY, 0, 0, isTouchEvent);
        }

        void stop() {
            glide.stop();
            // Bypass snapping: a zero-velocity native fling replaces the
            // previous scroller animation at its current position.
            super.fling(0);
        }

        @Override
        public void draw(Canvas canvas) {
            if (inPicture(canvas)) {
                drawWithoutEdgeEffects(this, canvas, () -> dispatchDraw(canvas));
            } else {
                drawing = true;
                stretching = false;
                super.draw(canvas);
                drawing = false;
            }
            frames++;
        }

        @Override
        public void postInvalidateOnAnimation() {
            if (drawing) stretching = true;
            super.postInvalidateOnAnimation();
        }

        @Override
        protected void dispatchDraw(Canvas canvas) {
            int range = getChildCount() == 0 ? 0
                    : Math.max(0, getChildAt(0).getWidth() - (getWidth() - getPaddingLeft() - getPaddingRight()));
            drawFaded(this, canvas, range, () -> super.dispatchDraw(canvas));
        }

        @Override
        public void onDrawForeground(Canvas canvas) {
            int save = insetBars(this, canvas, true);
            super.onDrawForeground(canvas);
            if (save >= 0) canvas.restoreToCount(save);
        }
    }

    /** Where the touch that {@link #claim} is deciding went down; deciding while true. */
    private float claimX, claimY;
    private boolean claiming, yielded, owning;
    /**
     * A view inside asked this one not to intercept the touch going on (an inner scroll view
     * claiming it): this view then gives up deciding, without ending the touch under it.
     */
    private boolean childClaimed;
    /** Owning the drag: where the last move was, to tell when it reaches an edge. */
    private float lastX, lastY;

    /**
     * A scroll view around this one along the same axis (a pager) intercepts the move that passes the
     * touch slop before this view sees it. From the down, while this view has content to move, it asks
     * the views around not to intercept; the first move past the slop decides: along the axis towards
     * content this view keeps the drag, otherwise the views around get the next move (as ZScroll does).
     * Returns whether this view gave the touch away: it no longer sees the touch.
     */
    private boolean claim(View scroller, MotionEvent e) {
        ViewParent parent = scroller.getParent();
        if (parent == null) return false;
        VScroll vertical = scroller instanceof VScroll ? (VScroll) scroller : null;
        if (yielded) {
            int a = e.getActionMasked();
            if (a == MotionEvent.ACTION_DOWN) yielded = false;
            else {
                if (a == MotionEvent.ACTION_UP || a == MotionEvent.ACTION_CANCEL) yielded = false;
                return true;
            }
        }
        switch (e.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
                claimX = e.getX();
                claimY = e.getY();
                owning = false;
                childClaimed = false;
                claiming = enabled && !jsBlocked && !gateBlocked && (horizontal
                        ? scroller.canScrollHorizontally(1) || scroller.canScrollHorizontally(-1)
                        : scroller.canScrollVertically(1) || scroller.canScrollVertically(-1));
                if (claiming) parent.requestDisallowInterceptTouchEvent(true);
                break;
            case MotionEvent.ACTION_MOVE:
                boolean sharesSheet = vertical != null && vertical.sheet != null && vertical.sheet.sharesSheetScroll();
                if (owning) {
                    // Holding the drag: at the edge it moves towards, the rest of the drag goes to
                    // the views around (a pager's next page), as ZScroll does.
                    float mx = e.getX() - lastX, my = e.getY() - lastY;
                    lastX = e.getX();
                    lastY = e.getY();
                    float along = horizontal ? mx : my;
                    boolean more = horizontal ? scroller.canScrollHorizontally(along < 0 ? 1 : -1)
                            : scroller.canScrollVertically(along < 0 ? 1 : -1);
                    if (!sharesSheet && along != 0 && !more && aroundTakes(mx, my)) {
                        owning = false;
                        parent.requestDisallowInterceptTouchEvent(false);
                        yielded = true;
                        return true;
                    }
                    break;
                }
                if (!claiming) break;
                float dx = e.getX() - claimX, dy = e.getY() - claimY;
                int slop = ViewConfiguration.get(scroller.getContext()).getScaledTouchSlop();
                if (Math.abs(dx) <= slop && Math.abs(dy) <= slop) break;
                claiming = false;
                // An inner scroll view claimed this touch on its down: it decides, and ending the touch
                // here would cancel it under the finger (a horizontal pager in a vertical list).
                if (childClaimed) break;
                if (vertical != null && Math.abs(dy) <= Math.abs(dx)) {
                    vertical.sheet = null;
                    sharesSheet = false;
                }
                // A pan of a view the touch went to takes a drag this view has no content to move for (a card
                // stack in a vertical list): it starts on this move, so ending the touch here would cancel it
                // before it could. It goes before the scroll views around, as one that takes no user input still
                // reports it can scroll (a host's paging container with swiping turned off), but not before this
                // view's pull to refresh or a pan around it (a sheet), which keep the drag as they do without it.
                Box inner = null;
                if (!scrolls(dx, dy) && scroller instanceof ViewGroup) {
                    inner = innerPan((ViewGroup) scroller, e.getDownTime(), dx, dy);
                }
                if (inner != null && !aroundPans(dx, dy)) {
                    // The platform scroll view would intercept this very move when it is also past the slop along
                    // its axis (a quick diagonal drag), before the pan sees it; the flag resets on the next down.
                    // A pan whose `panActivation` may still fail leaves it able to scroll the rest of the drag.
                    if (!inner.panGated()) {
                        ((ViewGroup) scroller).requestDisallowInterceptTouchEvent(true);
                    }
                    break;
                }
                if (!sharesSheet && !scrolls(dx, dy) && aroundTakes(dx, dy)) {
                    parent.requestDisallowInterceptTouchEvent(false);
                    yielded = true;
                    return true;
                }
                owning = true;
                lastX = e.getX();
                lastY = e.getY();
                break;
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_CANCEL:
                claiming = false;
                owning = false;
                break;
            default:
                break;
        }
        return false;
    }

    /**
     * Whether something around this view takes a drag by ({@code dx}, {@code dy}) px that this view has no content
     * to move for: its own pull to refresh, a pan of a view around it, or a scroll view around it that moves that
     * way (an outer list, a pager, the host's). With none, the drag stays with the platform scroll view, which pulls
     * its edge (the stretch from Android 12, the glow before) as a scroll view at its end does.
     */
    private boolean aroundTakes(float dx, float dy) {
        if (aroundPans(dx, dy)) return true;
        boolean across = Math.abs(dx) > Math.abs(dy);
        for (ViewParent p = getParent(); p instanceof View; p = p.getParent()) {
            View v = (View) p;
            if (across ? v.canScrollHorizontally(dx < 0 ? 1 : -1) : v.canScrollVertically(dy < 0 ? 1 : -1)) return true;
        }
        return false;
    }

    /**
     * Whether the pull to refresh of this view or of a scroll view around it, or a pan of a view around it, takes a
     * drag by ({@code dx}, {@code dy}) px that this view has no content to move for. A scroll view around pulls only
     * at its top, where it cannot scroll that way, so without its pull a sideways row of cards in a refreshing list
     * would keep the downward drag.
     *
     * @param dx the drag along x, px
     * @param dy the drag along y, px
     * @return whether a pull or a pan around takes the drag
     */
    private boolean aroundPans(float dx, float dy) {
        boolean down = dy > 0 && Math.abs(dy) > Math.abs(dx);
        if (down && canPull()) {
            return true;
        }
        for (ViewParent p = getParent(); p instanceof View; p = p.getParent()) {
            if (p instanceof Box && ((Box) p).takesPan(dx, dy)) {
                return true;
            }
            if (down && p instanceof ScrollBox && ((ScrollBox) p).takesPull()) {
                return true;
            }
        }
        return false;
    }

    /**
     * The view inside {@code group} on the path of the touch that went down at {@code downTime} whose pan takes a
     * drag by ({@code dx}, {@code dy}) px. Only the views that took the touch's DOWN count, so `pointerEvents`, hit
     * slop, overflow, clip paths and views drawn over the pan decide as they did for the DOWN.
     *
     * @param group the view to search inside
     * @param downTime the down time of the touch
     * @param dx the drag along x, px
     * @param dy the drag along y, px
     * @return that view, or null
     */
    private static Box innerPan(ViewGroup group, long downTime, float dx, float dy) {
        for (int i = group.getChildCount() - 1; i >= 0; i--) {
            View c = group.getChildAt(i);
            if (c instanceof Box) {
                Box b = (Box) c;
                if (!b.took(downTime)) {
                    continue;
                }
                if (b.takesPanInside(dx, dy)) {
                    return b;
                }
            } else if (c instanceof ScrollBox && !((ScrollBox) c).took(downTime)) {
                continue;
            }
            if (c instanceof ViewGroup) {
                Box b = innerPan((ViewGroup) c, downTime, dx, dy);
                if (b != null) {
                    return b;
                }
            }
        }
        return null;
    }

    /** Before the scroll view sees {@code e}: whether it ends the touch. */
    private boolean beforeTouch(MotionEvent e) {
        int action = e.getActionMasked();
        boolean up = action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL;
        if (up) flung = false;
        return up;
    }

    /** The finger lifted off the scroll view (after its fling, if any). */
    private void released() {
        if (!dragging) return;
        if (!flung && snaps()) {
            snap(0);
            flung = true;
        }
        emit(Native.SCROLL_DRAG_END);
        if (flung) {
            momentum = true;
            emit(Native.MOMENTUM_START);
        }
    }

    private void emit(int kind) {
        if (!mounter.wants(id, kind)) return;
        float d = mounter.density;
        mounter.event(id, kind, null, 0, scroller.getScrollX() / d, scroller.getScrollY() / d);
    }

    /**
     * Scrolls a descendant into the area above the bottom padding (the
     * keyboard). `requestRectangleOnScreen` cannot: ScrollView ignores its
     * padding when it decides whether a rectangle is visible.
     */
    /**
     * Scrolls {@code v} (and {@code margin} px around it) into view, over
     * {@code motion}: an animator from 0 to 1 the caller starts. The view is
     * as tall as its layout puts it, {@code growth} px more than now while
     * a layout animation still moves it there. False when there is nothing
     * to scroll (the animator is left alone).
     */
    boolean reveal(View v, int margin, int growth, ValueAnimator motion) {
        Rect r = new Rect(0, -margin, v.getWidth(), v.getHeight() + margin);
        scroller.offsetDescendantRectToMyCoords(v, r);
        int top = scroller.getScrollY();
        int bottom = top + scroller.getHeight() + growth - scroller.getPaddingBottom();
        int dy = r.bottom > bottom ? Math.min(r.bottom - bottom, r.top - top) : Math.min(0, r.top - top);
        if (dy == 0) return false;
        if (!(scroller instanceof ScrollView)) {
            scroller.scrollBy(0, dy);
            return false;
        }
        int x = scroller.getScrollX();
        motion.addUpdateListener(a -> scroller.scrollTo(x, top + Math.round(dy * (float) a.getAnimatedValue())));
        return true;
    }

    /** Saved pixel target in the new density, until content and viewport are laid out. */
    private boolean rescaling, rescaledContent;
    private int rescaledX, rescaledY;

    void rescale(float scale) {
        rescaledX = Math.round((rescaling ? rescaledX : scroller.getScrollX() + owedX) * scale);
        rescaledY = Math.round((rescaling ? rescaledY : scroller.getScrollY() + owedY) * scale);
        rescaling = true;
        rescaledContent = false;
        owedX = owedY = 0;
        removeCallbacks(settled);
        // Native motion also uses pixels: end it before restoring the
        // position, so an old fling cannot move it back on the next frame.
        stopMotion();
    }

    private void stopMotion() {
        if (scroller instanceof ZScroll) ((ZScroll) scroller).stop();
        else if (scroller instanceof VScroll) ((VScroll) scroller).stop();
        else if (scroller instanceof HScroll) ((HScroll) scroller).stop();
    }

    @Override
    protected void onSizeChanged(int w, int h, int oldW, int oldH) {
        super.onSizeChanged(w, h, oldW, oldH);
        if (h < oldH) mounter.scrollShrank(this);
    }

    @Override
    protected void onLayout(boolean changed, int l, int t, int r, int b) {
        super.onLayout(changed, l, t, r, b);
        if (!rescaling || !rescaledContent) return;
        // Unlike a core scroll command, changing coordinate systems does
        // not increment `applied`. A smaller content area may clamp this
        // final offset; tell the core so virtual lists follow the result.
        if (scroller instanceof ZScroll) ((ZScroll) scroller).scrollToPx(rescaledX, rescaledY, false);
        else scroller.scrollTo(rescaledX, rescaledY);
        // The zero-velocity native scroller must also start at this new
        // position, rather than writing its pre-rescale position next frame.
        stopMotion();
        rescaling = false;
        pinSticky();
        float d = mounter.density;
        mounter.scroll(id, scroller.getScrollX() / d, scroller.getScrollY() / d, applied);
        postDelayed(settled, 120);
    }

    /** Scrolls the core asked for that were applied (reported with offsets). */
    private int applied;

    /**
     * The part of the last {@code scrollByPx} or {@code scrollToPx} that the
     * scroll view clamped (px): the view or its content is about to change
     * size (e.g. while a layout animation resizes it, or a pager's pages
     * arrive after the command) and catches up when it does, until the user
     * scrolls.
     */
    private int owedX, owedY;
    /** Some of it is a {@code scrollToPx}'s, which may wait for content to come. */
    private boolean owedToCommand;

    void scrollByPx(int dx, int dy) {
        applied++;
        if (rescaling) {
            rescaledX += dx;
            rescaledY += dy;
            return;
        }
        if (owedX == 0 && owedY == 0) owedToCommand = false;
        int fromX = scroller.getScrollX(), fromY = scroller.getScrollY();
        int x = fromX + dx + owedX, y = fromY + dy + owedY;
        scroller.scrollTo(x, y);
        owedX = x - scroller.getScrollX();
        owedY = y - scroller.getScrollY();
        capOwed();
        // A fling in flight moves with the view: its next frame continues from here
        if (scroller instanceof VScroll) ((VScroll) scroller).glide.shift(scroller.getScrollY() - fromY);
        else if (scroller instanceof HScroll) ((HScroll) scroller).glide.shift(scroller.getScrollX() - fromX);
    }

    /**
     * The fling of the platform scroll views, run here: the same
     * {@code OverScroller} call as {@code ScrollView.fling} /
     * {@code HorizontalScrollView.fling} (so the same curve), without its
     * overfling past the end and plus a shift.
     * The platform's fling keeps its scroller private and sets the position
     * its curve reached every frame ({@code computeScroll}): a
     * {@code scrollTo} during it (the core's anchoring {@code ScrollBy}, as
     * rows above the viewport are measured mid-fling) lasted one frame, and
     * the content jumped by it (seen flinging up a chat in an inverted list;
     * a slow drag over the same rows kept them still). Starting the fling
     * again from the new place doesn't do: a fresh fling at the velocity
     * reached goes farther than the rest of the curve, and a fling crossing
     * many rows sped up and ran far past where it would have stopped.
     */
    private static final class Glide {
        /** {@code OverScroller}'s default duration, which {@code ScrollView.smoothScrollBy} uses. */
        private static final int SMOOTH_SCROLL_MS = 250;
        private final OverScroller curve;
        private int shift;
        private int last;
        private boolean bounded;
        /** An animated scroll ({@link #scrollTo}), not a fling. */
        private boolean smooth;
        /** The bounded curve's end and direction. */
        private int max, dir;

        Glide(Context context) {
            curve = new OverScroller(context);
        }

        void start(int pos, int velocity, int max, boolean bounces) {
            bounded = bounces;
            smooth = false;
            this.max = Math.max(0, max);
            dir = Integer.signum(velocity);
            shift = 0;
            last = 0;
            if (bounded) {
                // No overfling: the scroll view clamps every position to its content, so a curve past the end
                // never shows, yet it kept running there. Content that grew under it (a page appended to a
                // list resting at its end) let the clamped positions through: the view jumped past where the
                // fling had stopped and sprang back.
                curve.fling(pos, 0, velocity, 0, 0, Math.max(0, max), 0, 0, 0, 0);
            } else {
                // Keep the release curve but consume deltas against the live view.
                // A layout or anchor adjustment must not restart the curve.
                curve.fling(0, 0, velocity, 0, Integer.MIN_VALUE, Integer.MAX_VALUE, 0, 0, 0, 0);
            }
        }

        /**
         * An animated scroll command from {@code from} to {@code to}: the platform's smooth scroll
         * ({@code ScrollView.smoothScrollTo}, the same curve and duration), run here so it moves with the core's
         * anchoring scrolls ({@link #shift}) as a fling does. The platform's keeps its scroller private: an
         * anchoring {@code ScrollBy} during it (a row measured at its real size while a list scrolls to it) lasted
         * one frame, and the animation then went on to the target it had, short of the row by its growth.
         */
        void scrollTo(int from, int to) {
            bounded = true;
            smooth = true;
            shift = 0;
            last = 0;
            curve.startScroll(from, 0, to - from, 0, SMOOTH_SCROLL_MS);
        }

        /** Where a running animated scroll goes, else `at`; a fling is caught where it is. */
        int goal(int at) {
            return running() && smooth ? curve.getFinalX() + shift : at;
        }

        void shift(int d) {
            if (bounded && !curve.isFinished()) shift += d;
        }

        void stop() {
            curve.forceFinished(true);
        }

        boolean running() {
            return !curve.isFinished();
        }

        /** The position for this frame, or {@code Integer.MIN_VALUE} when not gliding. */
        int step(int current) {
            if (!curve.computeScrollOffset()) return Integer.MIN_VALUE;
            int pos = curve.getCurrX();
            if (bounded) return pos + shift;
            int target = current + (pos - last);
            last = pos;
            return target;
        }

        /**
         * The velocity (px/s, signed) left when a bounded glide runs into
         * the end it heads for, at {@code actual}, ending the glide; else 0.
         * The curve stops dead there (no overfling, see {@link #start}).
         */
        int absorb(int actual) {
            // Called right after a frame of the curve: the frame that reaches the end also finishes it
            if (!bounded || dir == 0) return 0;
            int pos = curve.getCurrX();
            if (dir > 0 ? pos < max : pos > 0) return 0;
            int velocity = Math.round(curve.getCurrVelocity()) * dir;
            stop();
            dir = 0;
            // Content shifted under it (anchoring): the view is not where the curve is, so not at its end. Content
            // that grew at the end lets the platform fling carry on into it, as a platform fling would
            if (actual != pos + shift) return 0;
            return velocity;
        }

        boolean consumed(int target, int actual) {
            // Like NestedScrollView: at a real edge, discard unconsumed
            // momentum. A later layout must not resurrect a settled fling.
            if (bounded || target == actual) return true;
            stop();
            return false;
        }
    }

    /** The end of the vertical scroll range once the view's layout animation ends. */
    private int laidOutEnd() {
        int view = scroller.getHeight() - scroller.getPaddingTop() - scroller.getPaddingBottom();
        return Math.max(0, content.contentHeight - view + getHeight() - Mounter.laidOutHeight(this));
    }

    /**
     * The core sends the content before a {@code ScrollBy} that needs it: only the view, still moving to its layout,
     * can keep one from its place. What goes past the end there would move the view as content comes later.
     */
    private void capOwed() {
        if (owedToCommand || owedY <= 0 || scroller instanceof ZScroll) return;
        owedY = Math.max(0, Math.min(owedY, laidOutEnd() - scroller.getScrollY()));
    }

    /**
     * The content got shorter while a layout animation still holds the view
     * taller than its layout: the scroll view clamps to the end it has at
     * that height, short of the one it will have. What lies between is owed
     * and paid as the view shrinks.
     */
    private void oweShrinking() {
        if (rescaling || getHeight() <= Mounter.laidOutHeight(this)) return;
        if (owedX == 0 && owedY == 0) owedToCommand = false;
        int view = scroller.getHeight() - scroller.getPaddingTop() - scroller.getPaddingBottom();
        int end = Math.max(0, content.contentHeight - view);
        int past = scroller.getScrollY() + owedY - end;
        if (past <= 0) return;
        scroller.scrollTo(scroller.getScrollX(), end);
        owedY = past;
        capOwed();
    }

    /** Pays what clamping kept back, as far as the current size allows. */
    private void payOwed() {
        if (rescaling || (owedX == 0 && owedY == 0)) return;
        int x = scroller.getScrollX() + owedX, y = scroller.getScrollY() + owedY;
        scroller.scrollTo(x, y);
        owedX = x - scroller.getScrollX();
        owedY = y - scroller.getScrollY();
        capOwed();
    }

    void scrollToPx(int x, int y, boolean animated) {
        applied++;
        if (rescaling) {
            rescaledX = x;
            rescaledY = y;
            return;
        }
        if (scroller instanceof ZScroll) {
            owedX = owedY = 0;
            ((ZScroll) scroller).scrollToPx(x, y, animated);
            return;
        }
        // Where the scroll view can go now; the rest is owed until the
        // content (or the view) grows to it (`payOwed`).
        int maxX = Math.max(0, content.getWidth() - scroller.getWidth());
        int maxY = Math.max(0, content.getHeight() - scroller.getHeight());
        int toX = Math.max(0, Math.min(x, maxX)), toY = Math.max(0, Math.min(y, maxY));
        owedX = x - toX;
        owedY = y - toY;
        owedToCommand = true;
        // A glide in flight (a fling, an earlier command) gives way to the command.
        Glide glide = scroller instanceof VScroll ? ((VScroll) scroller).glide
                : scroller instanceof HScroll ? ((HScroll) scroller).glide : null;
        if (glide != null) glide.stop();
        if (animated && glide != null) {
            if (horizontal) glide.scrollTo(scroller.getScrollX(), toX);
            else glide.scrollTo(scroller.getScrollY(), toY);
            scroller.postInvalidateOnAnimation();
        } else if (scroller instanceof ScrollView) {
            if (animated) ((ScrollView) scroller).smoothScrollTo(toX, toY);
            else scroller.scrollTo(toX, toY);
        } else {
            if (animated) ((HorizontalScrollView) scroller).smoothScrollTo(toX, toY);
            else scroller.scrollTo(toX, toY);
        }
    }

    // --- The host's handle (`NshScrollHandle`) ---------------------------

    int hostScrollX() {
        return scroller.getScrollX();
    }

    int hostScrollY() {
        return scroller.getScrollY();
    }

    int hostContentWidth() {
        return Math.max(content.contentWidth, scroller.getWidth());
    }

    int hostContentHeight() {
        return Math.max(content.contentHeight, scroller.getHeight());
    }

    int hostViewportWidth() {
        return scroller.getWidth();
    }

    int hostViewportHeight() {
        return scroller.getHeight();
    }

    /** Room still scrollable left, right, up and down (px), including content insets and zoom. */
    float[] scrollRoom() {
        int x = scroller.getScrollX(), y = scroller.getScrollY();
        int maxX, maxY;
        if (scroller instanceof ZScroll) {
            maxX = ((ZScroll) scroller).maxX();
            maxY = ((ZScroll) scroller).maxY();
        } else {
            maxX = horizontal ? Math.max(0, content.getWidth() + scroller.getPaddingLeft() + scroller.getPaddingRight() - scroller.getWidth()) : 0;
            maxY = horizontal ? 0 : Math.max(0, content.getHeight() + scroller.getPaddingTop() + scroller.getPaddingBottom() - scroller.getHeight());
        }
        return new float[] {Math.max(0, x), Math.max(0, maxX - x), Math.max(0, y), Math.max(0, maxY - y)};
    }

    /** Scrolls as the user would: not one of the core's scrolls (`applied`). */
    void hostScrollBy(int dx, int dy, boolean animated) {
        if (scroller instanceof ZScroll) {
            ((ZScroll) scroller).scrollToPx(scroller.getScrollX() + dx, scroller.getScrollY() + dy, animated);
        } else if (animated && scroller instanceof ScrollView) {
            hostAnimating = true;
            ((ScrollView) scroller).smoothScrollBy(dx, dy);
        } else if (animated && scroller instanceof HorizontalScrollView) {
            hostAnimating = true;
            ((HorizontalScrollView) scroller).smoothScrollBy(dx, dy);
        } else {
            scroller.scrollBy(dx, dy);
        }
    }

    boolean horizontal() {
        return horizontal;
    }

    /** `sign` along this view's axis: Left and Right follow what a mirrored (right-to-left) list shows. */
    private int keySign(int sign, boolean across) {
        return across && mounter.mirrored(id) ? -sign : sign;
    }

    /** Whether a key can move this view towards `sign` ({@link KeyDispatch#scroll}); a zoomed one takes none. */
    boolean keyScrolls(int sign, boolean across) {
        if (scroller == null || !enabled || scroller instanceof ZScroll) return false;
        int s = keySign(sign, across);
        return horizontal ? scroller.canScrollHorizontally(s) : scroller.canScrollVertically(s);
    }

    /** Scrolls by a key as the user would, animated; a repeat goes on from where the running scroll goes. */
    void keyScroll(int move, int sign, boolean across) {
        Glide glide = scroller instanceof VScroll ? ((VScroll) scroller).glide : ((HScroll) scroller).glide;
        int at = horizontal ? scroller.getScrollX() : scroller.getScrollY();
        float[] room = scrollRoom();
        int max = at + Math.round(horizontal ? room[1] : room[3]);
        int to = ScrollKeys.target(move, keySign(sign, across), glide.goal(at),
                horizontal ? scroller.getWidth() : scroller.getHeight(), max, mounter.density);
        hostStop();
        glide.scrollTo(at, to);
        scroller.postInvalidateOnAnimation();
    }

    /** Ends a fling or a smooth scroll where it is; nothing when at rest. */
    void hostStop() {
        if (scroller instanceof VScroll) ((VScroll) scroller).glide.stop();
        else if (scroller instanceof HScroll) ((HScroll) scroller).glide.stop();
        if (!momentum && !hostAnimating) return;
        hostAnimating = false;
        if (scroller instanceof ZScroll) {
            ((ZScroll) scroller).stop();
        } else {
            // The first empty smooth scroll replaces the animation with one
            // that still runs (a scroll view that sees a touch down then
            // takes the whole gesture, a horizontal scroll view inside never
            // gets it); the second, within the platform's gap between
            // animated scrolls, aborts it. A zero fling (`stopMotion`) would
            // leave the running one.
            for (int i = 0; i < 2; i++) {
                if (scroller instanceof ScrollView) ((ScrollView) scroller).smoothScrollBy(0, 0);
                else if (scroller instanceof HorizontalScrollView) ((HorizontalScrollView) scroller).smoothScrollBy(0, 0);
            }
        }
        if (momentum) {
            momentum = false;
            emit(Native.MOMENTUM_END);
        }
    }

    /** Scrolling came to rest (no API for it: no change for a moment). */
    private void settled() {
        hostAnimating = false;
        if (touching) {
            postDelayed(settled, 120);
            return;
        }
        if (momentum) {
            momentum = false;
            emit(Native.MOMENTUM_END);
        }
        mounter.scrollEnded(id);
        float d = mounter.density;
        mounter.event(id, Native.SCROLL_END, null, 0, scroller.getScrollX() / d, scroller.getScrollY() / d);
    }

    // --- Zoom ------------------------------------------------------------

    /** `ScrollBehavior` zoom settings. */
    private boolean zooms, bouncesZoom = true, pinch = true, centerContent;
    private float minZoom = 1, maxZoom = 1;

    /**
     * The platform's indicator (Material's swipe-to-refresh, dp): the disc's size, the room around its spinner, its
     * elevation, where its top rests below the top edge while refreshing, and how far past that a pull drags it.
     */
    private static final float DISC = 40, DISC_PADDING = 8, DISC_ELEVATION = 6, DISC_REST = 24, DISC_STRETCH = 32;

    /**
     * Pull to refresh: whether the platform's indicator shows, where (dp) a pull refreshes and the travel kept while
     * refreshing (the disc's rest; an app's own indicator, the room above the content).
     */
    private boolean refreshIndicator = true;
    private float refreshThreshold = DISC + DISC_REST, refreshInset = DISC + DISC_REST;

    /** `refreshIndicator`: the app draws its own, {@code height} dp tall, in place of the spinner. */
    void setRefresh(boolean own, float height) {
        float inset = own ? height : DISC + DISC_REST;
        boolean changed = refreshIndicator == own || inset != refreshInset;
        refreshIndicator = !own;
        refreshThreshold = own ? height : DISC + DISC_REST;
        refreshInset = inset;
        if (!changed) return;
        if (own) {
            spinner.setVisibility(GONE);
        } else if (refreshing) {
            showSpinner(1);
        }
        // The content moves only for an app's own indicator.
        place();
        // A refresh in progress keeps the room of the indicator now showing.
        if (refreshing && !pulling) animatePull(inset * mounter.density, null);
    }

    void setZoom(boolean zooms, float min, float max, boolean bouncesZoom, boolean pinch, boolean center) {
        minZoom = min;
        maxZoom = max;
        this.bouncesZoom = bouncesZoom;
        this.pinch = pinch;
        centerContent = center;
        if (zooms != this.zooms) {
            this.zooms = zooms;
            build();
        } else if (scroller instanceof ZScroll) {
            ZScroll z = (ZScroll) scroller;
            z.setScale(Math.max(minZoom, Math.min(maxZoom, z.scale)), z.getWidth() / 2f, z.getHeight() / 2f);
        }
    }

    /** How much larger the content shows than it is laid out. */
    float zoom() {
        return scroller instanceof ZScroll ? ((ZScroll) scroller).scale : 1;
    }

    /** Whether its content can be zoomed in. */
    boolean zoomsIn() {
        return zooms && maxZoom > 1;
    }

    /** `zoomTo` (content point in dp). */
    void zoomTo(float scale, boolean hasCenter, float x, float y, boolean animated) {
        if (!(scroller instanceof ZScroll)) return;
        float d = mounter.density;
        ((ZScroll) scroller).zoomTo(scale, hasCenter, x * d, y * d, animated);
    }

    /**
     * A zoomable scroll view (UIScrollView's zooming, which Android lacks):
     * the content is scaled around its top left corner and scrolled both
     * ways by this view's own scroll offset. Pinches zoom around their focal
     * point, drags (any number of fingers) pan and fling, and both bounce
     * past the limits when allowed.
     */
    private final class ZScroll extends FrameLayout {
        float scale = 1;
        /** The pinch's scale without the rubber band beyond the limits. */
        private float rawScale = 1;
        private final ScaleGestureDetector detector;
        private final OverScroller glide;
        private VelocityTracker velocity;
        private final int slop, minFling, maxFling;
        private float downX, downY, lastX, lastY;
        private boolean panning;
        /** The touch went down on content that pans: the first drag past the slop is this view's to give away. */
        private boolean deciding;
        /** Panning at an edge, the drag outward is left to a scroll view around (a pager's next page). */
        private boolean yielding;
        private android.animation.ValueAnimator zoomAnimation;
        /** How long nothing moves before the zoomed content counts as at rest (ms). */
        private static final int REST_MS = 100;
        private final Runnable rest = this::rested;
        private final android.animation.AnimatorListenerAdapter zoomEnd = new android.animation.AnimatorListenerAdapter() {
            @Override
            public void onAnimationEnd(android.animation.Animator animation) {
                // Not one stopped halfway: a touch or another zoom goes on from there.
                if (zoomAnimation == animation && zoomAnimation.getAnimatedFraction() >= 1) restSoon();
            }
        };

        ZScroll(Context context) {
            super(context);
            ViewConfiguration c = ViewConfiguration.get(context);
            slop = c.getScaledTouchSlop();
            minFling = c.getScaledMinimumFlingVelocity();
            maxFling = c.getScaledMaximumFlingVelocity();
            glide = new OverScroller(context);
            detector = new ScaleGestureDetector(context, new ScaleGestureDetector.SimpleOnScaleGestureListener() {
                @Override
                public boolean onScaleBegin(ScaleGestureDetector d) {
                    if (!pinch) return false;
                    stop();
                    rawScale = scale;
                    startPan();
                    return true;
                }

                @Override
                public boolean onScale(ScaleGestureDetector d) {
                    rawScale *= d.getScaleFactor();
                    setScale(rubber(rawScale), d.getFocusX(), d.getFocusY());
                    return true;
                }
            });
            detector.setQuickScaleEnabled(false);
        }

        /** Beyond the limits a pinch meets growing resistance (or none goes there). */
        private float rubber(float s) {
            if (s > maxZoom) return bouncesZoom ? maxZoom * (float) Math.pow(s / maxZoom, 0.35) : maxZoom;
            if (s < minZoom) return bouncesZoom ? minZoom * (float) Math.pow(s / minZoom, 0.35) : minZoom;
            return s;
        }

        private float contentWidth() {
            return content.contentWidth * scale;
        }

        private float contentHeight() {
            return content.contentHeight * scale;
        }

        /** `centerContent`: where content narrower than the viewport starts. */
        private float offsetX(float s) {
            float free = getWidth() - getPaddingLeft() - getPaddingRight() - content.contentWidth * s;
            return centerContent ? Math.max(0, free / 2) : 0;
        }

        private float offsetY(float s) {
            float free = getHeight() - getPaddingTop() - getPaddingBottom() - content.contentHeight * s;
            return centerContent ? Math.max(0, free / 2) : 0;
        }

        private int maxX() {
            return (int) Math.max(0, getPaddingLeft() + contentWidth() + getPaddingRight() - getWidth());
        }

        private int maxY() {
            return (int) Math.max(0, getPaddingTop() + contentHeight() + getPaddingBottom() - getHeight());
        }

        /** No platform fading edges here: the same fade as the other scroll views, along `horizontal`. */
        @Override
        protected void dispatchDraw(Canvas canvas) {
            drawFaded(this, canvas, horizontal ? maxX() : maxY(), () -> super.dispatchDraw(canvas));
        }

        @Override
        protected void onMeasure(int widthSpec, int heightSpec) {
            setMeasuredDimension(MeasureSpec.getSize(widthSpec), MeasureSpec.getSize(heightSpec));
            measureContent();
        }

        private void measureContent() {
            content.measure(MeasureSpec.makeMeasureSpec(content.contentWidth, MeasureSpec.EXACTLY),
                    MeasureSpec.makeMeasureSpec(content.contentHeight, MeasureSpec.EXACTLY));
        }

        @Override
        protected void onLayout(boolean changed, int l, int t, int r, int b) {
            layoutContent();
        }

        private void layoutContent() {
            int x = getPaddingLeft(), y = getPaddingTop();
            content.layout(x, y, x + content.contentWidth, y + content.contentHeight);
            apply();
        }

        /** The core's content size changed. */
        void placeContent() {
            measureContent();
            layoutContent();
            scrollTo(clamp(getScrollX(), maxX()), clamp(getScrollY(), maxY()));
        }

        private void apply() {
            // Around the top left (a Box resets its pivot when resized).
            content.setPivotX(0);
            content.setPivotY(0);
            content.setScaleX(scale);
            content.setScaleY(scale);
            content.setTranslationX(offsetX(scale));
            content.setTranslationY(offsetY(scale));
            // The zoom changes the range: scaling the content alone does not draw the fades again.
            if (fading) invalidate();
        }

        /** Zooms to {@code s} keeping the content under ({@code fx}, {@code fy}) (view px) in place. */
        void setScale(float s, float fx, float fy) {
            float px = (getScrollX() + fx - getPaddingLeft() - offsetX(scale)) / scale;
            float py = (getScrollY() + fy - getPaddingTop() - offsetY(scale)) / scale;
            place(s, px, py, fx, fy);
        }

        /** Zooms to {@code s} with content point ({@code px}, {@code py}) (unzoomed px) at ({@code fx}, {@code fy}). */
        private void place(float s, float px, float py, float fx, float fy) {
            boolean changed = s != scale;
            scale = s;
            apply();
            int x = Math.round(px * s + getPaddingLeft() + offsetX(s) - fx);
            int y = Math.round(py * s + getPaddingTop() + offsetY(s) - fy);
            int sx = getScrollX(), sy = getScrollY();
            // Before the offset, whose report the new scale goes out with.
            if (changed) mounter.zoom(id, s);
            scrollTo(clamp(x, maxX()), clamp(y, maxY()));
            if (changed && sx == getScrollX() && sy == getScrollY()) {
                float d = mounter.density;
                mounter.scroll(id, getScrollX() / d, getScrollY() / d, applied);
            }
        }

        /** The content moved or a zoom ended: once it stays, the images in sight are decoded for its scale. */
        private void restSoon() {
            if (scale <= 1) return;
            removeCallbacks(rest);
            postDelayed(rest, REST_MS);
        }

        private void rested() {
            // Fingers held still in a pan or a pinch: their release asks again.
            if (scale <= 1 || panning || detector.isInProgress() || !glide.isFinished()) return;
            if (zoomAnimation != null && zoomAnimation.isRunning()) return;
            mounter.zoomRested(content);
        }

        @Override
        protected void onScrollChanged(int l, int t, int oldl, int oldt) {
            super.onScrollChanged(l, t, oldl, oldt);
            restSoon();
        }

        private int clamp(int v, int max) {
            return Math.max(0, Math.min(max, v));
        }

        void zoomTo(float target, boolean hasCenter, float x, float y, boolean animated) {
            stop();
            float to = Math.max(minZoom, Math.min(maxZoom, target));
            float w = getWidth() / 2f, h = getHeight() / 2f;
            float fromX = (getScrollX() + w - getPaddingLeft() - offsetX(scale)) / scale;
            float fromY = (getScrollY() + h - getPaddingTop() - offsetY(scale)) / scale;
            float toX = hasCenter ? x : fromX, toY = hasCenter ? y : fromY;
            if (!animated) {
                place(to, toX, toY, w, h);
                restSoon();
                return;
            }
            float from = scale;
            zoomAnimation = android.animation.ValueAnimator.ofFloat(0, 1);
            zoomAnimation.setDuration(300);
            zoomAnimation.setInterpolator(new android.view.animation.DecelerateInterpolator(1.5f));
            zoomAnimation.addUpdateListener(a -> {
                float t = (float) a.getAnimatedValue();
                place(from + (to - from) * t, fromX + (toX - fromX) * t, fromY + (toY - fromY) * t, w, h);
            });
            zoomAnimation.addListener(zoomEnd);
            zoomAnimation.start();
        }

        void scrollToPx(int x, int y, boolean animated) {
            stop();
            int tx = clamp(x, maxX()), ty = clamp(y, maxY());
            if (animated) {
                glide.startScroll(getScrollX(), getScrollY(), tx - getScrollX(), ty - getScrollY(), 300);
                postInvalidateOnAnimation();
            } else {
                scrollTo(tx, ty);
            }
        }

        private void stop() {
            if (!glide.isFinished()) glide.forceFinished(true);
            if (zoomAnimation != null) {
                zoomAnimation.cancel();
                zoomAnimation = null;
            }
        }

        /** The focal point of the fingers down (without one lifting now). */
        private float focus(MotionEvent e, boolean x) {
            int skip = e.getActionMasked() == MotionEvent.ACTION_POINTER_UP ? e.getActionIndex() : -1;
            float sum = 0;
            int n = 0;
            for (int i = 0; i < e.getPointerCount(); i++) {
                if (i == skip) continue;
                sum += x ? e.getX(i) : e.getY(i);
                n++;
            }
            return n > 0 ? sum / n : 0;
        }

        private void startPan() {
            panning = true;
            getParent().requestDisallowInterceptTouchEvent(true);
        }

        /** Follows the fingers; true once this view took the gesture. */
        private boolean track(MotionEvent e) {
            if (velocity == null) velocity = VelocityTracker.obtain();
            velocity.addMovement(e);
            detector.onTouchEvent(e);
            float fx = focus(e, true), fy = focus(e, false);
            switch (e.getActionMasked()) {
                case MotionEvent.ACTION_DOWN:
                    // A touch catches a glide.
                    boolean gliding = !glide.isFinished();
                    stop();
                    panning = gliding;
                    yielding = false;
                    downX = lastX = fx;
                    downY = lastY = fy;
                    // A scroll view around (a pager) intercepts at the same slop, before this view sees the move.
                    deciding = !panning && (maxX() > 0 || maxY() > 0);
                    if (deciding) getParent().requestDisallowInterceptTouchEvent(true);
                    break;
                case MotionEvent.ACTION_POINTER_DOWN:
                case MotionEvent.ACTION_POINTER_UP:
                    lastX = fx;
                    lastY = fy;
                    if (pinch && e.getPointerCount() > 1) startPan();
                    break;
                case MotionEvent.ACTION_MOVE: {
                    if (!panning) {
                        float dx = fx - downX, dy = fy - downY;
                        if (deciding && (Math.abs(dx) > slop || Math.abs(dy) > slop)) {
                            deciding = false;
                            if (!pans(dx, dy)) {
                                // Nothing to move this way: the views around get the next move.
                                getParent().requestDisallowInterceptTouchEvent(false);
                                break;
                            }
                        }
                        // Only a drag along an axis with room starts a pan: content as
                        // wide as the view doesn't bounce sideways (UIScrollView's
                        // `alwaysBounceHorizontal` off).
                        boolean along = (Math.abs(dx) > slop && maxX() > 0)
                                || (Math.abs(dy) > slop && maxY() > 0);
                        if (along) {
                            startPan();
                            lastX = fx;
                            lastY = fy;
                        }
                    }
                    if (panning) {
                        float mx = lastX - fx, my = lastY - fy;
                        boolean out = e.getPointerCount() == 1 && !detector.isInProgress()
                                && (yielding ? !inward(mx) : handsOver(mx, my));
                        if (out != yielding) {
                            yielding = out;
                            getParent().requestDisallowInterceptTouchEvent(!out);
                        }
                        // Handed over from the edge, not from the rubber band past it: a cancel does not spring back.
                        if (out) scrollTo(clamp(getScrollX(), maxX()), getScrollY());
                        panBy(out ? 0 : mx, my);
                        lastX = fx;
                        lastY = fy;
                    }
                    break;
                }
                default:
                    break;
            }
            return panning;
        }

        /** Whether a finger's drag by ({@code dx}, {@code dy}) has content to move along its main axis. */
        private boolean pans(float dx, float dy) {
            if (Math.abs(dx) >= Math.abs(dy)) return dx < 0 ? getScrollX() < maxX() : getScrollX() > 0;
            return dy < 0 ? getScrollY() < maxY() : getScrollY() > 0;
        }

        /** Whether a horizontal scroll by {@code mx} goes back into the content. */
        private boolean inward(float mx) {
            return mx > 0 ? getScrollX() < maxX() : mx < 0 && getScrollX() > 0;
        }

        /** Whether a scroll by ({@code mx}, {@code my}) pushes past a horizontal edge where a scroll view around can go on. */
        private boolean handsOver(float mx, float my) {
            if (Math.abs(mx) <= Math.abs(my)) return false;
            if (mx > 0 ? getScrollX() < maxX() : getScrollX() > 0) return false;
            for (ViewParent p = ScrollBox.this.getParent(); p != null; p = p.getParent()) {
                if (p instanceof ScrollBox && ((ScrollBox) p).scrolls(-mx, -my)) return true;
            }
            return false;
        }

        /** Scrolls by a finger's move, resisting past the edges (or stopping there). */
        private void panBy(float dx, float dy) {
            int x = getScrollX(), y = getScrollY();
            scrollTo(x + Math.round(resist(x, dx, maxX())), y + Math.round(resist(y, dy, maxY())));
        }

        private float resist(int at, float d, int max) {
            float next = at + d;
            if (next >= 0 && next <= max) return d;
            // An axis with no room stays put, as the other scroll views do
            // (`OVER_SCROLL_IF_CONTENT_SCROLLS`).
            if (!bounces || max <= 0) return Math.max(0, Math.min(max, next)) - at;
            return d / 2;
        }

        /** The fingers lifted: settle the zoom, then bounce back or glide. */
        private void release() {
            panning = false;
            float vx = 0, vy = 0;
            if (velocity != null) {
                velocity.computeCurrentVelocity(1000, maxFling);
                vx = velocity.getXVelocity();
                vy = velocity.getYVelocity();
                velocity.recycle();
                velocity = null;
            }
            if (scale > maxZoom || scale < minZoom) {
                zoomBack();
                return;
            }
            restSoon();
            int x = getScrollX(), y = getScrollY(), mx = maxX(), my = maxY();
            if (x < 0 || y < 0 || x > mx || y > my) {
                glide.springBack(x, y, 0, mx, 0, my);
                postInvalidateOnAnimation();
            } else if (Math.hypot(vx, vy) > minFling) {
                int over = bounces ? Math.round(48 * mounter.density) : 0;
                // Overscroll only along an axis with room, as the drag.
                glide.fling(x, y, Math.round(-vx), Math.round(-vy), 0, mx, 0, my,
                        mx > 0 ? over : 0, my > 0 ? over : 0);
                flung = true;
                postInvalidateOnAnimation();
            }
        }

        /** A pinch ended beyond the limits: back to the nearest one. */
        private void zoomBack() {
            float to = Math.max(minZoom, Math.min(maxZoom, scale));
            float from = scale, fx = lastX, fy = lastY;
            float px = (getScrollX() + fx - getPaddingLeft() - offsetX(scale)) / scale;
            float py = (getScrollY() + fy - getPaddingTop() - offsetY(scale)) / scale;
            zoomAnimation = android.animation.ValueAnimator.ofFloat(0, 1);
            zoomAnimation.setDuration(250);
            zoomAnimation.setInterpolator(new android.view.animation.DecelerateInterpolator());
            zoomAnimation.addUpdateListener(a -> {
                float t = (float) a.getAnimatedValue();
                place(from + (to - from) * t, px, py, fx, fy);
            });
            zoomAnimation.addListener(zoomEnd);
            zoomAnimation.start();
        }

        @Override
        public void computeScroll() {
            if (glide.computeScrollOffset()) {
                scrollTo(glide.getCurrX(), glide.getCurrY());
                postInvalidateOnAnimation();
            }
        }

        @Override
        public boolean onInterceptTouchEvent(MotionEvent e) {
            if (!enabled || jsBlocked || gateBlocked) return false;
            return track(e);
        }

        @SuppressLint("ClickableViewAccessibility")
        @Override
        public boolean onTouchEvent(MotionEvent e) {
            if (!enabled || jsBlocked || gateBlocked) return false;
            boolean up = beforeTouch(e);
            int action = e.getActionMasked();
            // A down that reaches here was seen by the interception already.
            if (action != MotionEvent.ACTION_DOWN) track(e);
            if (up) {
                if (action == MotionEvent.ACTION_UP) release();
                else {
                    panning = false;
                    if (scale > maxZoom || scale < minZoom) zoomBack();
                    else restSoon();
                }
                released();
            }
            return true;
        }
    }

    // --- Pull to refresh -------------------------------------------------

    private boolean canPull() {
        return !horizontal && !zooms && (events & (1L << Native.REFRESH)) != 0 && scroller.getScrollY() == 0;
    }

    /** Whether this view starts its pull on the next downward move once a view inside lets it intercept the touch. */
    private boolean takesPull() {
        return !refreshing && canPull();
    }

    @Override
    public boolean dispatchTouchEvent(MotionEvent e) {
        if (retired) return false;
        int action = e.getActionMasked();
        // Where its clip path cuts it away, the touch goes to the views below.
        if (action == MotionEvent.ACTION_DOWN && decor.clipsOut(this, e.getX(), e.getY())) return false;
        // Under a sibling that takes touches there, the touch is that one's (Box.covered).
        if (action == MotionEvent.ACTION_DOWN && Box.covered(this)) return false;
        touching = action != MotionEvent.ACTION_UP && action != MotionEvent.ACTION_CANCEL;
        if (action == MotionEvent.ACTION_DOWN) {
            // The user scrolls now: what was owed no longer applies.
            owedX = owedY = 0;
            dragging = false;
            tapMode = tapMode(e);
            // "never": the touch goes on as usual; a tap only dismisses the keyboard (Mounter.keyboardTap).
            if (tapMode == 0) mounter.startTapOnly(this);
            tapX = e.getRawX();
            tapY = e.getRawY();
            tapMoved = false;
        }
        if (action == MotionEvent.ACTION_MOVE && tapMode >= 0) moved(e);
        if (dismissMode == 2 && android.os.Build.VERSION.SDK_INT >= 30) {
            dragKeyboard(e);
        } else if (action == MotionEvent.ACTION_MOVE && dismissMode != 0) {
            float slop = ViewConfiguration.get(getContext()).getScaledTouchSlop();
            if (Math.abs(e.getY() - startY) > slop) hideKeyboard();
        }
        if (action == MotionEvent.ACTION_DOWN) startY = e.getY();
        boolean handled;
        // Before the touch stops it (`Glide.stop`, `ZScroll.stop`).
        boolean gliding = action == MotionEvent.ACTION_DOWN && gliding();
        dispatching = true;
        try {
            handled = super.dispatchTouchEvent(e);
        } finally {
            dispatching = false;
        }
        // For a pan around this view (Box.scrollTakes): a touch that a view
        // above took never comes here, and leaves the time of an older one.
        if (action == MotionEvent.ACTION_DOWN) downTime = handled ? e.getDownTime() : -1;
        forwardPress(e, handled, gliding);
        if (action == MotionEvent.ACTION_UP && tapMode == 2 && !dragging && !tapMoved
                && !handlesTap(this, e.getDownTime(), e.getX(), e.getY())) {
            hideKeyboard();
        }
        if (!touching) {
            if (tapMode == 0) mounter.endTapOnly(this);
            tapMode = -1;
        }
        return handled;
    }

    /** The finger takes the keyboard along once it reaches it ({@link KeyboardDrag}). */
    @android.annotation.TargetApi(30)
    private void dragKeyboard(MotionEvent e) {
        KeyboardDrag drag = mounter.keyboardDrag;
        boolean dragging = drag != null && !drag.over();
        switch (e.getActionMasked()) {
            case MotionEvent.ACTION_MOVE:
                if (dragging) {
                    drag.move(e);
                } else {
                    drag = KeyboardDrag.begin(this, e, mounter.density, this::keyboardDismissed);
                    if (drag != null) mounter.keyboardDrag = drag;
                }
                break;
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_CANCEL:
                if (dragging) drag.release();
                break;
            default:
        }
    }

    /** The drag took the keyboard away: the field loses the focus, as when a drag or a tap hides it. */
    private void keyboardDismissed() {
        if (getRootView().findFocus() != null || mounter.focusedInput() != null) mounter.host.requestFocus();
    }

    /**
     * Hands a touch the scroll view itself took (none of the views inside it) to {@link #pressBox}: the down, then the
     * up of a tap, or a cancel once the touch scrolls, zooms or moves past the slop. Moves are not handed on, so the
     * box never pans for a drag the scroll view takes. {@code gliding}: the touch went down while the content glided.
     */
    private void forwardPress(MotionEvent e, boolean handled, boolean gliding) {
        int action = e.getActionMasked();
        if (action == MotionEvent.ACTION_DOWN) {
            // A touch that catches a glide only stops it, as on iOS.
            pressBox = handled && !gliding && !content.took(e.getDownTime()) ? pressTarget() : null;
            if (pressBox != null) sendPress(e, MotionEvent.ACTION_DOWN);
            return;
        }
        if (pressBox == null) return;
        // A pan of that box intercepted the drag (this view got the cancel): it handles the touch itself now.
        if (action == MotionEvent.ACTION_CANCEL && pressBox.panning()) {
            pressBox = null;
            return;
        }
        if (action == MotionEvent.ACTION_MOVE) moved(e);
        boolean ends = action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL;
        boolean scrolled = dragging || tapMoved || action == MotionEvent.ACTION_POINTER_DOWN;
        if (!ends && !scrolled) return;
        if (action == MotionEvent.ACTION_UP) moved(e);
        boolean tap = action == MotionEvent.ACTION_UP && !dragging && !tapMoved;
        sendPress(e, tap ? MotionEvent.ACTION_UP : MotionEvent.ACTION_CANCEL);
        pressBox = null;
    }

    /** The content moves on its own: a fling, a snap, an animated scroll or a zoom settling. */
    private boolean gliding() {
        if (momentum || hostAnimating) return true;
        if (scroller instanceof VScroll) return ((VScroll) scroller).glide.running();
        if (scroller instanceof HScroll) return ((HScroll) scroller).glide.running();
        if (scroller instanceof ZScroll) {
            ZScroll z = (ZScroll) scroller;
            return !z.glide.isFinished() || (z.zoomAnimation != null && z.zoomAnimation.isRunning());
        }
        return false;
    }

    /** The box a touch on this scroll view presses: see {@link #pressBox}. */
    private Box pressTarget() {
        if (mounter.handlesPress(id)) return content;
        for (ViewParent p = getParent(); p instanceof View; p = p.getParent()) {
            if (p instanceof Box && mounter.handlesPress(((Box) p).id)) return (Box) p;
        }
        return null;
    }

    /** {@code e} as {@code action} to {@link #pressBox}, in its coordinates. */
    private void sendPress(MotionEvent e, int action) {
        Box to = pressBox;
        MotionEvent local = MotionEvent.obtain(e);
        local.setAction(action);
        android.graphics.Matrix m = new android.graphics.Matrix();
        if (to == content) {
            // Inward: from this view down to its content, through the scroll and any zoom.
            for (View v = content; v != this; ) {
                View p = (View) v.getParent();
                m.postConcat(Skew.matrix(v));
                m.postTranslate(v.getLeft() - p.getScrollX(), v.getTop() - p.getScrollY());
                v = p;
            }
            android.graphics.Matrix inverse = new android.graphics.Matrix();
            if (m.invert(inverse)) m = inverse;
        } else {
            for (View v = this; v != to; ) {
                View p = (View) v.getParent();
                m.postConcat(Skew.matrix(v));
                m.postTranslate(v.getLeft() - p.getScrollX(), v.getTop() - p.getScrollY());
                v = p;
            }
        }
        local.transform(m);
        // Pressed in after the tap timeout, as inside a platform scroll view: a drag that scrolls shows no press.
        to.fromScroll = true;
        try {
            to.onTouchEvent(local);
        } finally {
            to.fromScroll = false;
        }
        local.recycle();
    }

    private void moved(MotionEvent e) {
        float slop = ViewConfiguration.get(getContext()).getScaledTouchSlop();
        if (Math.hypot(e.getRawX() - tapX, e.getRawY() - tapY) > slop) tapMoved = true;
    }

    /** Whether the touch, ending with {@code up} (in a root's coordinates), is a tap: quick, and it moved nothing. */
    boolean stillTap(MotionEvent up) {
        moved(up);
        return !dragging && !tapMoved && up.getEventTime() - up.getDownTime() < ViewConfiguration.getLongPressTimeout();
    }

    /**
     * How a touch treats the keyboard ({@code keyboardShouldPersistTaps}):
     * -1 when no input is focused, the keyboard is down (the back button
     * hides it and leaves the input focused) or the touch is on an input,
     * else the mode of the outermost scroll view that does not let taps
     * through.
     */
    private int tapMode(MotionEvent e) {
        if (mounter.focusedInput() == null || !keyboardShown() || inputAt(this, e.getX(), e.getY())) return -1;
        for (ViewParent p = getParent(); p != null; p = p.getParent()) {
            if (p instanceof ScrollBox && ((ScrollBox) p).keyboardTaps != 1) return -1;
        }
        return keyboardTaps == 1 ? -1 : keyboardTaps;
    }

    /**
     * Whether the soft keyboard shows. Before Android 11 the window does not
     * say: a focused input is taken to have it up.
     */
    private boolean keyboardShown() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return true;
        WindowInsets insets = getRootWindowInsets();
        return insets == null || insets.isVisible(WindowInsets.Type.ime());
    }

    /**
     * Whether an input is under ({@code x}, {@code y}) of {@code group}: in
     * any child there, topmost first, as a touch a child does not take goes
     * on to the one below (a decoration over a field does not hide it).
     */
    private static boolean inputAt(ViewGroup group, float x, float y) {
        for (int i = group.getChildCount() - 1; i >= 0; i--) {
            View c = group.getChildAt(i);
            if (c.getVisibility() != VISIBLE) continue;
            float lx = localX(group, c, x), ly = localY(group, c, y);
            if (lx < 0 || ly < 0 || lx >= c.getWidth() || ly >= c.getHeight()) continue;
            if (c instanceof InputBox) return true;
            if (c instanceof ViewGroup && inputAt((ViewGroup) c, lx, ly)) return true;
        }
        return false;
    }

    /**
     * Whether the touch that went down at {@code downTime} went to something inside {@code group} that handles
     * taps. NSH's views count only on the path of the touch's DOWN, so `pointerEvents`, hit slop, overflow, clip
     * paths and views drawn over a control decide as they did for the DOWN (an icon drawn over its button with
     * `pointerEvents` none lets the touch through to the button). Other views count where they are under
     * ({@code x}, {@code y}) of {@code group}.
     */
    private static boolean handlesTap(ViewGroup group, long downTime, float x, float y) {
        for (int i = group.getChildCount() - 1; i >= 0; i--) {
            View c = group.getChildAt(i);
            if (c.getVisibility() != VISIBLE) continue;
            float lx = localX(group, c, x), ly = localY(group, c, y);
            if (c instanceof Box) {
                if (!((Box) c).took(downTime)) continue;
            } else if (c instanceof ScrollBox) {
                if (!((ScrollBox) c).took(downTime)) continue;
            } else if (lx < 0 || ly < 0 || lx >= c.getWidth() || ly >= c.getHeight()) {
                continue;
            }
            if (c.isClickable() || c.isLongClickable() || c instanceof InputBox || c instanceof android.widget.SeekBar) {
                return true;
            }
            return c instanceof ViewGroup && handlesTap((ViewGroup) c, downTime, lx, ly);
        }
        return false;
    }

    private static float localX(ViewGroup group, View child, float x) {
        return x + group.getScrollX() - child.getLeft() - child.getTranslationX();
    }

    private static float localY(ViewGroup group, View child, float y) {
        return y + group.getScrollY() - child.getTop() - child.getTranslationY();
    }

    void hideKeyboard() {
        // The focused field is usually outside this scroll view (a chat's composer below its list).
        View focused = getRootView().findFocus();
        if (focused == null) focused = mounter.focusedInput();
        if (focused == null) return;
        InputMethodManager imm = (InputMethodManager) getContext().getSystemService(Context.INPUT_METHOD_SERVICE);
        imm.hideSoftInputFromWindow(focused.getWindowToken(), 0);
        mounter.host.requestFocus();
    }

    @Override
    public boolean onInterceptTouchEvent(MotionEvent e) {
        if (!takesPull()) return false;
        if (e.getActionMasked() == MotionEvent.ACTION_MOVE) {
            float dy = e.getY() - startY;
            float slop = ViewConfiguration.get(getContext()).getScaledTouchSlop();
            if (dy > slop) {
                pulling = true;
                startY = e.getY();
                return true;
            }
        }
        return false;
    }

    @SuppressLint("ClickableViewAccessibility")
    @Override
    public boolean onTouchEvent(MotionEvent e) {
        if (!pulling) return false;
        float d = mounter.density;
        switch (e.getActionMasked()) {
            case MotionEvent.ACTION_MOVE:
                // Resistance like a rubber band.
                setPull(Math.max(0, (e.getY() - startY) * 0.5f));
                if (refreshIndicator) showSpinner(Math.min(1, pull / (refreshThreshold * d)));
                return true;
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_CANCEL:
                pulling = false;
                // The disc stops short of a long pull: let go, it heads back from where it is, not after a pause.
                if (refreshIndicator) setPull(Math.min(pull, discTravel()));
                if (pull >= refreshThreshold * d) {
                    setRefreshing(true);
                    mounter.event(id, Native.REFRESH);
                } else {
                    animatePull(0, () -> spinner.setVisibility(GONE));
                }
                return true;
        }
        return true;
    }

    void setRefreshing(boolean on) {
        if (on == refreshing) return;
        refreshing = on;
        float d = mounter.density;
        if (on) {
            if (refreshIndicator) showSpinner(1);
            animatePull(refreshInset * d, null);
        } else {
            animatePull(0, () -> spinner.setVisibility(GONE));
        }
    }

    private void setPull(float px) {
        if (px == pull) return;
        pull = px;
        place();
        // The pull is not a scroll: the offset stays 0.
        mounter.pull(id, px / mounter.density);
    }

    /**
     * Places the pull: the platform's disc comes down from just above the top edge (below the content inset, where
     * the content starts) as far as the pull, up to a little past where it rests, and the content stays; for an app's
     * own indicator the content moves down by the pull instead.
     */
    private void place() {
        float d = mounter.density;
        if (refreshIndicator) {
            scroller.setTranslationY(0);
            spinner.setTranslationY(insetTop - DISC * d + Math.min(pull, discTravel()));
        } else {
            scroller.setTranslationY(pull);
        }
        if (stickyCells.length > 0) pinSticky();
    }

    /** How far (px) a pull takes the platform's disc down: a little past where it rests. */
    private float discTravel() {
        return (refreshInset + DISC_STRETCH) * mounter.density;
    }

    /** Shows the platform's indicator at {@code alpha}, in the colors of the current light or dark appearance. */
    private void showSpinner(float alpha) {
        if (spinner.getVisibility() != VISIBLE) {
            boolean dark = mounter.night();
            // Material 3's indicator: the primary color on a high surface container.
            disc.setColor(systemColor(dark ? 0xff2b2930 : 0xfff7f2fa,
                    dark ? android.R.color.system_neutral1_800 : android.R.color.system_neutral1_10));
            spinner.setIndeterminateTintList(android.content.res.ColorStateList.valueOf(systemColor(
                    dark ? 0xffd0bcff : 0xff6750a4,
                    dark ? android.R.color.system_accent1_200 : android.R.color.system_accent1_600)));
            spinner.setVisibility(VISIBLE);
        }
        spinner.setAlpha(alpha);
    }

    /** A system color (Android 12's dynamic colors), or {@code baseline} before them. */
    private int systemColor(int baseline, int res) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) return getContext().getColor(res);
        return baseline;
    }

    private void animatePull(float to, Runnable end) {
        android.animation.ValueAnimator a = android.animation.ValueAnimator.ofFloat(pull, to);
        a.setDuration(250);
        a.addUpdateListener(v -> setPull((float) v.getAnimatedValue()));
        if (end != null) {
            a.addListener(new android.animation.AnimatorListenerAdapter() {
                @Override
                public void onAnimationEnd(android.animation.Animator animation) {
                    end.run();
                }
            });
        }
        a.start();
    }
}
