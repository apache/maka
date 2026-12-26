package com.longbridge.nsh;

import android.annotation.TargetApi;
import android.graphics.Canvas;
import android.graphics.RecordingCanvas;
import android.graphics.RenderEffect;
import android.graphics.RenderNode;
import android.graphics.Shader;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewTreeObserver;

/**
 * `backdrop-filter: blur()` (API 31+): before every frame what lies behind
 * the view is recorded into a render node (display lists only, nothing is
 * rasterized here): from the window's root down to the view, each
 * ancestor's background and the siblings drawn before the next ancestor.
 * The view, its children and everything above it stay out (recording the
 * whole window would make the node contain the view, which draws the
 * node). The node blurs, and the view's background draws it clipped to its
 * shape, under its own background and children, as CSS does.
 *
 * The node is recorded small and drawn stretched, filtered. Skia's GPU blur
 * scales its input down until the deviation is at most {@link #SIGMA} px
 * before it blurs, so a backdrop recorded at that size looks the same, and
 * its layer, which the whole backdrop is drawn into on every frame, has a
 * fraction of the pixels: a view of the screen's size blurred by 24 pt is
 * recorded at about a tenth of its width and height. A view nothing of which
 * is on screen records nothing.
 *
 * A backdrop records again only after something that may show in it changed
 * ({@link #changed}): every invalidation in a window of boxes reaches its
 * outermost box, which marks the backdrops it can reach. An animated canvas
 * elsewhere on the screen leaves them as they are, so the RenderThread
 * neither replays their recording nor blurs them again on its frames.
 *
 * The backdrop is drawn into a {@link android.graphics.Picture} and the
 * picture into the node, so the node holds no render nodes of the window:
 * the RenderThread would otherwise reach those nodes twice in a frame and,
 * when one of them changed (an animated canvas anywhere in a sibling drawn
 * whole), take the whole layer of every backdrop as damaged, replaying and
 * blurring each again (`RenderNode::prepareTreeImpl`). A picture is drawn in
 * software, which cannot draw a WebView, a video, a view with a render effect
 * or on a layer of its own, a scroll view while it is stretched past its end,
 * nor the blur of a backdrop over this one: when
 * the backdrop holds any of those ({@link #needsRenderNodes}), it is recorded
 * into the node directly, as it is every frame. So is a backdrop whatever is
 * behind it changes on frame after frame (an animation under it) when drawing
 * that in software is costly ({@link #costly}, a canvas of hundreds of shapes
 * under the blur): a picture would draw all of it again on each frame, while
 * the node only refers to the display lists the views already recorded, and
 * the layer is blurred again anyway. Content that is cheap for the views it
 * has (rows of text or cards scrolling under the blur) stays in pictures,
 * which hold only what is in the blur's reach, where the node would make the
 * RenderThread walk every view of the siblings it refers to, for each
 * backdrop. Once nothing behind it changed
 * for a frame, it is recorded into a picture again, which lets go of those
 * references; while it keeps changing, every {@link #RETRY}th frame tries a
 * picture again, its cost having maybe been a first frame's (classes loaded,
 * code compiled) or what is behind having become cheaper to draw.
 *
 * A modal's content is in a dialog window of its own, whose tree holds
 * nothing of the app under it: a backdrop that reaches that window's root
 * draws first what shows under the window ({@link #under}: the app's view and
 * the windows of the dialogs shown under it), always through a picture, and
 * an invalidation in one of those windows makes it record again.
 */
@TargetApi(31)
final class Backdrop implements ViewTreeObserver.OnPreDrawListener, View.OnAttachStateChangeListener {
    /** Recording a backdrop (nested backdrops do not record meanwhile, nor ripples into a picture: {@link Ripple}). */
    static boolean recording;
    /** The backdrops in windows, which invalidations in the same window mark ({@link #changed}). */
    private static final java.util.ArrayList<Backdrop> attached = new java.util.ArrayList<>();
    /** The box invalidating for a change inside its bounds ({@link Box#invalidateInside}), or null. */
    static View inside;
    private static final android.graphics.Rect changedRect = new android.graphics.Rect();

    private final View view;
    /** The root of the window the view is attached to, which only its invalidations reach. */
    private View window;
    final RenderNode node = new RenderNode("nsh-backdrop");
    private float blurPx;
    /** The node's size, of the view's: its blur's deviation is at most {@link #SIGMA}. */
    private float scale = 1;
    /** The largest deviation Skia's GPU blur blurs by without scaling its input down (px). */
    private static final float SIGMA = 4;
    private final int[] at = new int[2], rootAt = new int[2];
    private final android.graphics.Rect visible = new android.graphics.Rect();
    private java.util.Set<WebBox> webViews = java.util.Collections.newSetFromMap(new java.util.IdentityHashMap<>());
    private java.util.Set<WebBox> sampledWebViews = java.util.Collections.newSetFromMap(new java.util.IdentityHashMap<>());
    /**
     * What the last recording drew under the view's window, bottom to top:
     * in a modal's dialog window, when nothing in it hides them, the app's
     * view and the windows of the dialogs under it ({@link ModalHost#under}).
     * Empty elsewhere.
     */
    private java.util.List<View> under = java.util.Collections.emptyList();
    /**
     * Whether something that may show in the backdrop changed since it was
     * recorded. Only a recording that starts inside a box ({@link #observed})
     * can rely on it: invalidations above the outermost box reach no box.
     */
    private boolean stale = true;
    /** Whether the last recording started below the window's outermost box. */
    private boolean observed;
    /**
     * Where changes show in the last recording: the view's visible box in the
     * window's root, widened by the blur's radius, which reaches it from
     * there. And what it was taken at: the view's place and size in the
     * window, its scale and the group it started at.
     */
    private final android.graphics.Rect recorded = new android.graphics.Rect();
    private final int[] recordedAt = new int[4];
    private View recordedFrom;
    private float recordedScale;
    /** Whether the last recording went through a picture (no render nodes of the window in it). */
    private boolean pictured;
    /** Whether something behind it had changed at the pre-draw before (it may be animating). */
    private boolean wasStale;
    /** How long drawing the last picture took, in nanoseconds. */
    private long pictureNanos;
    /** A picture slower than this to draw may not be drawn again on every frame ({@link #costly}). */
    private static final long COSTLY = 1_000_000;
    /** What the RenderThread takes to walk one view a node refers to, at the least (ns); several times that under other blurs. */
    private static final long WALK = 20_000;
    /** Frames recorded into the node in a row because a picture was costly, and how many before one is tried again. */
    private int costlyFrames;
    private static final int RETRY = 30;

    Backdrop(View view) {
        this.view = view;
        node.setPivotX(0);
        node.setPivotY(0);
        view.addOnAttachStateChangeListener(this);
        if (view.isAttachedToWindow()) onViewAttachedToWindow(view);
    }

    void setBlur(float px) {
        if (px == blurPx) return;
        blurPx = px;
        stale = true;
        // The deviation of a blur radius, as hwui converts it (`Blur::convertRadiusToSigma`).
        float sigma = 0.57735f * px + 0.5f;
        scale = px > 0 && sigma > SIGMA ? SIGMA / sigma : 1;
        float radius = scale < 1 ? (SIGMA - 0.5f) / 0.57735f : px;
        node.setRenderEffect(px > 0 ? RenderEffect.createBlurEffect(radius, radius, Shader.TileMode.CLAMP) : null);
        view.invalidate();
    }

    /** Stops recording (the view no longer blurs its backdrop). */
    void release() {
        attached.remove(this);
        view.removeOnAttachStateChangeListener(this);
        view.getViewTreeObserver().removeOnPreDrawListener(this);
        node.discardDisplayList();
        releaseWebViews();
        under = java.util.Collections.emptyList();
    }

    @Override
    public void onViewAttachedToWindow(View v) {
        v.getViewTreeObserver().addOnPreDrawListener(this);
        window = v.getRootView();
        if (!attached.contains(this)) attached.add(this);
        stale = true;
    }

    @Override
    public void onViewDetachedFromWindow(View v) {
        v.getViewTreeObserver().removeOnPreDrawListener(this);
        attached.remove(this);
        window = null;
        node.discardDisplayList();
        releaseWebViews();
        under = java.util.Collections.emptyList();
    }

    /**
     * Something in a window of boxes invalidated (`target`, a descendant of
     * its outermost box `outer`, or `outer` itself is not reported): each
     * backdrop it may show in records again before its next frame. A change of
     * what a box draws inside its bounds ({@link Box#invalidateInside}) marks
     * only the backdrops over those bounds; any other (a move, a new child, a
     * background, a scroll) may show anywhere and marks every backdrop but
     * those it lies in, whose recordings never hold what is in them. A
     * backdrop in a dialog whose recording holds this window ({@link #under})
     * records again too, its view invalidated: nothing else draws the dialog
     * again for a change in another window.
     */
    static void changed(View outer, View target) {
        if (attached.isEmpty()) return;
        boolean bounded = target == inside && target.getGlobalVisibleRect(changedRect);
        if (target == inside && !bounded) return; // Nothing of it is on screen.
        View window = outer.getRootView();
        for (int i = 0; i < attached.size(); i++) {
            Backdrop backdrop = attached.get(i);
            if (backdrop.stale) continue;
            if (backdrop.window != window) {
                if (backdrop.drawsUnder(window)) {
                    backdrop.stale = true;
                    backdrop.view.invalidate();
                }
                continue;
            }
            if (target != backdrop.view && within(target, backdrop.view, outer)) continue;
            if (!bounded || android.graphics.Rect.intersects(changedRect, backdrop.recorded)) backdrop.stale = true;
        }
    }

    /** Whether the last recording drew `window` (a root view) under the view's window. */
    private boolean drawsUnder(View window) {
        for (int i = 0; i < under.size(); i++) {
            if (under.get(i).getRootView() == window) return true;
        }
        return false;
    }

    /**
     * Whether any view blurs its backdrop. A blur draws what is behind it from beyond its bounds and on the
     * RenderThread, so a change inside a box's bounds may show anywhere over the blur ({@link BackdropWatch}).
     */
    static boolean any() {
        return !attached.isEmpty();
    }

    /** Whether `view` is a descendant of `group`, both under `outer`. */
    private static boolean within(View view, View group, View outer) {
        for (android.view.ViewParent p = view.getParent(); p instanceof View; p = p.getParent()) {
            if (p == group) return true;
            if (p == outer) return false;
        }
        return false;
    }

    @Override
    public boolean onPreDraw() {
        View root = view.getRootView();
        int w = view.getWidth(), h = view.getHeight();
        if (recording) return true;
        if (!(root instanceof ViewGroup) || root == view || w == 0 || h == 0) {
            releaseWebViews();
            return true;
        }
        // The chain from the root down to the view.
        java.util.ArrayList<View> chain = new java.util.ArrayList<>();
        for (View v = view; v != null; v = v.getParent() instanceof View ? (View) v.getParent() : null) {
            chain.add(0, v);
        }
        if (chain.get(0) != root) {
            releaseWebViews();
            return true;
        }
        // Off screen (a pager's other pages, a drawer slid out), the node would still be drawn into
        // its layer and blurred on every frame.
        if (!view.isShown() || !view.getGlobalVisibleRect(visible)) {
            node.discardDisplayList();
            releaseWebViews();
            return true;
        }
        view.getLocationInWindow(at);
        root.getLocationInWindow(rootAt);
        int from = coveredFrom(chain);
        under = from == 0 ? ModalHost.under(chain) : java.util.Collections.emptyList();
        // Nothing that shows in the backdrop changed since it was recorded, which only boxes can tell.
        View start = chain.get(from);
        boolean observed = from > 0 && start instanceof Box && chain.get(from - 1) instanceof Box;
        boolean animating = stale && wasStale && costly(chain, from) && costlyFrames < RETRY;
        costlyFrames = animating ? costlyFrames + 1 : 0;
        wasStale = stale;
        if (pictured && observed && this.observed && !stale && node.hasDisplayList() && start == recordedFrom
                && scale == recordedScale && recordedAt[0] == at[0] && recordedAt[1] == at[1]
                && recordedAt[2] == w && recordedAt[3] == h) {
            return true;
        }
        int sw = Math.max(1, (int) Math.ceil(w * scale)), sh = Math.max(1, (int) Math.ceil(h * scale));
        node.setPosition(0, 0, sw, sh);
        // Stretched by the node, not by the view's display list: an older backdrop's pre-draw can
        // record the view before this one records the node at another size (#2101).
        node.setScaleX((float) w / sw);
        node.setScaleY((float) h / sh);
        // An older backdrop's pre-draw can build this view's display list before this node has one
        // (#2101): the view drew nothing and stays clean, so redraw it once the node has content.
        boolean had = node.hasDisplayList();
        int reach = (int) Math.ceil(blurPx) + 1;
        recorded.set(visible);
        recorded.inset(-reach, -reach);
        recordings++;
        pictured = !animating && !needsRenderNodes(chain, from);
        if (pictured) {
            long started = System.nanoTime();
            android.graphics.Picture picture = new android.graphics.Picture();
            record(picture.beginRecording(sw, sh), chain, from, sw, sh, w, h, null);
            picture.endRecording();
            pictureNanos = System.nanoTime() - started;
            RecordingCanvas canvas = node.beginRecording(sw, sh);
            canvas.drawPicture(picture);
            node.endRecording();
        } else {
            RecordingCanvas canvas = node.beginRecording(sw, sh);
            try {
                record(canvas, chain, from, sw, sh, w, h, this);
            } finally {
                node.endRecording();
            }
        }
        this.observed = observed;
        stale = false;
        recordedAt[0] = at[0];
        recordedAt[1] = at[1];
        recordedAt[2] = w;
        recordedAt[3] = h;
        recordedFrom = start;
        recordedScale = scale;
        for (WebBox web : webViews) {
            if (!sampledWebViews.contains(web)) web.releaseCaptureLayer();
        }
        java.util.Set<WebBox> previous = webViews;
        webViews = sampledWebViews;
        sampledWebViews = previous;
        sampledWebViews.clear();
        if (!had) view.invalidate();
        return true;
    }

    /**
     * Whether drawing the last picture took longer than the node would take
     * instead: what it costs the RenderThread to walk the views behind, again
     * for every backdrop and every frame. A canvas of hundreds of shapes is a
     * single view; cards with shadows scrolling under several blurs are
     * hundreds, and a picture of them takes a millisecond or two.
     */
    private boolean costly(java.util.List<View> chain, int from) {
        return pictureNanos > COSTLY && pictureNanos > viewsBehind(chain, from) * WALK;
    }

    /** How many views are behind, in the blur's reach or not: those the node would refer to. */
    private static int viewsBehind(java.util.List<View> chain, int from) {
        int views = 0;
        for (int depth = from; depth + 1 < chain.size(); depth++) {
            ViewGroup group = (ViewGroup) chain.get(depth);
            for (int i = 0; i < group.getChildCount(); i++) {
                View child = group.getChildAt(i);
                if (child == chain.get(depth + 1)) break;
                if (child.getVisibility() == View.VISIBLE && !onlyBlurs(child)) views += views(child);
            }
        }
        return views;
    }

    private static int views(View v) {
        int views = 1;
        if (v instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) v;
            for (int i = 0; i < group.getChildCount(); i++) {
                View child = group.getChildAt(i);
                if (child.getVisibility() == View.VISIBLE) views += views(child);
            }
        }
        return views;
    }

    // --- Pictures kept of what a backdrop draws ------------------------------------------
    //
    // While a page scrolls under a blur the backdrop records on every frame, though what is behind it only moves: the
    // cards of a list were drawn anew each time, their text shaped and their paths built, 1–3 ms of the UI thread a
    // frame. So a box of the size of a card is drawn into a picture of its own once, and that picture into each
    // recording, until anything in the box changes. A box's invalidations reach the box around it, as those that make
    // a backdrop record again do ({@link #changed}), which forgets the picture ({@link Box#onDescendantInvalidated}).

    /** Tag of a child of a box: its picture ({@link Kept}). */
    private static final int R_PICTURE = 0x7f0e7f05;
    /** Counts the recordings, of every backdrop: the last one that left a box out ({@link Box#outOfReach}). */
    private static int recordings;
    /** The views that have a picture. */
    private static final java.util.Set<View> KEPT = java.util.Collections.newSetFromMap(new java.util.WeakHashMap<>());
    /** A box is being drawn into the picture kept of it: those in it are drawn as they are. */
    private static boolean keeping;

    /** A box as it draws, from {@code pad} px left of it and above it. */
    private static final class Kept {
        final android.graphics.Picture picture = new android.graphics.Picture();
        int pad;
    }

    /** Whether a box is drawn from a picture ({@link #drawKept}): one holding views, no larger than half the screen. */
    private static boolean keeps(Box box) {
        if (box.getChildCount() == 0 || !box.contained()) return false;
        android.util.DisplayMetrics screen = box.getResources().getDisplayMetrics();
        return (long) box.getWidth() * box.getHeight() * 2 <= (long) screen.widthPixels * screen.heightPixels
                && Skew.matrix(box).isIdentity();
    }

    /**
     * Draws {@code child} of {@code parent} into a backdrop's picture from the picture kept of it, taken first if there
     * is none, or not at all where the backdrop does not reach it. False: not such a child, nothing was drawn.
     */
    static boolean drawKept(Canvas canvas, Box parent, View child) {
        if (!(child instanceof Box) || canvas.isHardwareAccelerated() || keeping) return false;
        Box box = (Box) child;
        if (box.outOfReach == recordings) return true;
        if (!keeps(box)) return false;
        int pad = box.decor.reach();
        int left = child.getLeft() - pad, top = child.getTop() - pad;
        if (canvas.quickReject(left, top, child.getRight() + pad, child.getBottom() + pad)) return true;
        Object tag = child.getTag(R_PICTURE);
        Kept kept = tag instanceof Kept ? (Kept) tag : null;
        if (kept == null || kept.pad != pad) {
            kept = new Kept();
            kept.pad = pad;
            parent.keepsPictures = true;
            // Its drawing may invalidate it (a fade's next frame): it is then not kept.
            child.setTag(R_PICTURE, kept);
            keeping = true;
            try {
                Canvas own = kept.picture.beginRecording(child.getWidth() + 2 * pad, child.getHeight() + 2 * pad);
                own.translate(-left, -top);
                parent.drawChildAnew(own, child);
            } finally {
                keeping = false;
                kept.picture.endRecording();
            }
            if (child.getTag(R_PICTURE) != null) KEPT.add(child);
        }
        int save = canvas.save();
        canvas.translate(left, top);
        canvas.drawPicture(kept.picture);
        canvas.restoreToCount(save);
        return true;
    }

    /** Something in {@code child} changed, or it left its box: its picture goes. */
    static void forget(View child) {
        if (child.getTag(R_PICTURE) == null) return;
        child.setTag(R_PICTURE, null);
        KEPT.remove(child);
    }

    /** Whether any view has a picture, which a change in it has to reach. */
    static boolean keepsAny() {
        return !KEPT.isEmpty();
    }

    /** Lets go of every picture, and of the bitmaps they draw ({@link Caches}). */
    static void clearCaches() {
        for (View v : KEPT) v.setTag(R_PICTURE, null);
        KEPT.clear();
    }

    /**
     * Draws what is behind the view into `canvas` (`sw` by `sh`), the window
     * moved so the view's place is at the origin. `capture`, when non-null,
     * samples the WebViews it draws (a render node's recording only).
     */
    private void record(Canvas canvas, java.util.List<View> chain, int from, int sw, int sh, int w, int h,
            Backdrop capture) {
        canvas.scale((float) sw / w, (float) sh / h);
        canvas.translate(rootAt[0] - at[0], rootAt[1] - at[1]);
        recording = true;
        try {
            drawUnder(canvas, chain.get(0));
            behind(canvas, chain, 0, capture, from);
        } finally {
            recording = false;
        }
    }

    /**
     * Draws {@link #under} into `canvas` from the top-left of `root`, the
     * view's window. Into a picture even when the backdrop is recorded into
     * the node: the node would otherwise refer to render nodes of another
     * window, which that window's renderer and this one's would both prepare
     * on every frame. A WebView, a video or a filter under the dialog is left
     * out of its blur, as a picture leaves them out.
     */
    private void drawUnder(Canvas canvas, View root) {
        if (under.isEmpty()) return;
        View[] views = under.toArray(new View[0]);
        if (!canvas.isHardwareAccelerated()) {
            Pictures.drawViews(canvas, root, views);
            return;
        }
        android.graphics.Picture picture = new android.graphics.Picture();
        Pictures.drawViews(picture.beginRecording(root.getWidth(), root.getHeight()), root, views);
        picture.endRecording();
        canvas.drawPicture(picture);
    }

    /**
     * Whether {@link #behind} would draw, from `chain[from]` on, something a
     * picture cannot hold ({@link #softwareCannotDraw}): the backdrop is then
     * recorded into the node directly.
     */
    private boolean needsRenderNodes(java.util.List<View> chain, int from) {
        boolean placed = true;
        for (View v : chain) placed &= placesAsLaidOut(v);
        for (int depth = from; depth + 1 < chain.size(); depth++) {
            ViewGroup group = (ViewGroup) chain.get(depth);
            View next = chain.get(depth + 1);
            group.getLocationInWindow(groupAt);
            int x = groupAt[0] - rootAt[0] - group.getScrollX(), y = groupAt[1] - rootAt[1] - group.getScrollY();
            for (int i = 0; i < group.getChildCount(); i++) {
                View child = group.getChildAt(i);
                if (child == next) break;
                if (child.getVisibility() != View.VISIBLE || onlyBlurs(child)) continue;
                if (softwareCannotDraw(child, x + child.getLeft(), y + child.getTop(), placed)) return true;
            }
        }
        return false;
    }

    private final int[] groupAt = new int[2];

    /** Whether what is in {@code v} shows where it is laid out: no transform, skew or shared element's scale moves it. */
    private static boolean placesAsLaidOut(View v) {
        return Skew.matrix(v).isIdentity() && !(v instanceof Box && ((Box) v).scalesChildren());
    }

    /**
     * Whether drawing `v` in software (into a picture) would leave out what it
     * shows: a WebView or a video (drawn by the RenderThread or a surface), and
     * over this one's recorded area, a render effect or a layer of its own
     * (filters, blend modes, transitions), the blur of another backdrop, or a
     * press ripple animating there ({@link Ripple}). A filtered view elsewhere
     * on the screen (a blurred picture in a card the blur is not over) is
     * drawn into the picture without its effect, where the picture's bounds
     * cut it out: it would otherwise keep every backdrop drawn after it in
     * recording into the node, its whole backdrop again on every frame. Nor
     * does it look into a box out of reach that the picture leaves out
     * ({@link #drawKept}): of a list's rows, those under the blur are few.
     * {@code v} is at {@code x}, {@code y} in the root, when {@code placed}:
     * everything around it shows where it is laid out ({@link #placesAsLaidOut}).
     */
    private boolean softwareCannotDraw(View v, int x, int y, boolean placed) {
        if (placed && v instanceof Box) {
            Box box = (Box) v;
            int pad = box.decor.reach();
            if (!recorded.intersects(x - pad, y - pad, x + v.getWidth() + pad, y + v.getHeight() + pad) && keeps(box)) {
                box.outOfReach = recordings;
                return false;
            }
        }
        if (v instanceof WebBox || v instanceof VideoBox || v instanceof android.view.TextureView
                || v instanceof android.view.SurfaceView) {
            return true;
        }
        if (Effects.layered(v) && overlapsRecorded(v)) return true;
        if (v != view && Decor.under(v) instanceof Decor && Decor.of(v).backdrop != null
                && overlapsRecorded(v)) {
            return true;
        }
        // A picture leaves out ripples (`Ripple.draw`): one animating here must show in the blur.
        if (Ripple.animatingIn(v) && overlapsRecorded(v)) return true;
        // It leaves out the overscroll stretch too, a property of the scroller's render node.
        if (v instanceof ScrollBox && ((ScrollBox) v).stretching() && overlapsRecorded(v)) return true;
        if (v instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) v;
            placed = placed && placesAsLaidOut(v);
            for (int i = 0; i < group.getChildCount(); i++) {
                View child = group.getChildAt(i);
                if (child.getVisibility() == View.VISIBLE && softwareCannotDraw(child, x + child.getLeft() - group.getScrollX(),
                        y + child.getTop() - group.getScrollY(), placed)) {
                    return true;
                }
            }
        }
        return false;
    }

    private final android.graphics.Rect nestedRect = new android.graphics.Rect();

    /** Whether `v` shows on screen where this backdrop records. */
    private boolean overlapsRecorded(View v) {
        return v.getGlobalVisibleRect(nestedRect) && android.graphics.Rect.intersects(nestedRect, recorded);
    }

    /** A WebView's functor must draw once, at its own size, before a filtered layer samples it. */
    private void sampleWebViews(View source) {
        if (source.getVisibility() != View.VISIBLE) return;
        if (source instanceof WebBox) {
            WebBox web = (WebBox) source;
            if (sampledWebViews.add(web) && !webViews.contains(web)) web.retainCaptureLayer();
        } else if (source instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) source;
            for (int i = 0; i < group.getChildCount(); i++) sampleWebViews(group.getChildAt(i));
        }
    }

    private void releaseWebViews() {
        for (WebBox web : webViews) web.releaseCaptureLayer();
        webViews.clear();
    }

    /** Draws what `chain[depth]` (a group, in its own space) shows behind `chain[depth + 1]`. */
    static void behind(Canvas canvas, java.util.List<View> chain, int depth) {
        behind(canvas, chain, depth, null, 0);
    }

    /**
     * As {@link #behind(Canvas, java.util.List, int)}, drawing nothing of the
     * groups above `chain[from]`: only their offsets and transforms, down to it.
     */
    private static void behind(Canvas canvas, java.util.List<View> chain, int depth, Backdrop capture, int from) {
        ViewGroup group = (ViewGroup) chain.get(depth);
        View next = chain.get(depth + 1);
        android.graphics.drawable.Drawable background = Decor.under(group);
        if (background != null && depth >= from) {
            // A group drawn first in this frame sizes its background only when it draws
            // (`View.drawBackground`), after this pre-draw: until then it painted nothing here.
            android.graphics.Rect bounds = background.getBounds();
            if (bounds.left != 0 || bounds.top != 0 || bounds.width() != group.getWidth()
                    || bounds.height() != group.getHeight()) {
                background.setBounds(0, 0, group.getWidth(), group.getHeight());
            }
            background.draw(canvas);
        }
        for (int i = 0; i < group.getChildCount(); i++) {
            View child = group.getChildAt(i);
            if (child != next && (depth < from || child.getVisibility() != View.VISIBLE)) continue;
            if (recording && !canvas.isHardwareAccelerated() && child instanceof Box
                    && ((Box) child).outOfReach == recordings) {
                continue;
            }
            int save = canvas.save();
            canvas.translate(child.getLeft() - group.getScrollX(), child.getTop() - group.getScrollY());
            android.graphics.Matrix matrix = Skew.matrix(child);
            if (!matrix.isIdentity()) canvas.concat(matrix);
            if (child.getAlpha() < 1) canvas.saveLayerAlpha(null, Math.round(child.getAlpha() * 255));
            if (child == next) {
                if (depth + 2 < chain.size()) behind(canvas, chain, depth + 1, capture, from);
                canvas.restoreToCount(save);
                return;
            }
            if (onlyBlurs(child)) {
                canvas.restoreToCount(save);
                continue;
            }
            if (capture != null) capture.sampleWebViews(child);
            // `View.draw` leaves out the child's render node and with it its outline clip (`Decor.drawClipped`).
            Decor.drawnWithoutNode = child;
            try {
                child.draw(canvas);
            } finally {
                Decor.drawnWithoutNode = null;
            }
            canvas.restoreToCount(save);
        }
    }

    /**
     * The deepest group of `chain` whose background hides everything drawn
     * before it where the view is, or 0: its background is opaque over its
     * whole box, the view's box lies inside it, no group from the root
     * down to it is translucent, and nothing on the chain scales or turns.
     * The backdrop starts there. A screen pushed
     * over another hides the one under it, which each backdrop on it would
     * otherwise record and the RenderThread walk again, on every frame the
     * covered screen is shown (the gallery's Styles over its index: five
     * layers of a progressive blur, 676 covered views, 112–146 ms of a Pixel
     * 10 Pro's RenderThread a frame in `prepareTree`).
     */
    private int coveredFrom(java.util.List<View> chain) {
        int last = chain.size() - 1;
        // The node holds the window's pixels in the box at the view's place, unturned and unscaled
        // (`onPreDraw`); only when nothing on the chain scales or turns is that box the view's own.
        for (View v : chain) {
            if (!movesOnly(Skew.matrix(v))) return 0;
        }
        android.graphics.RectF box = new android.graphics.RectF(0, 0, view.getWidth(), view.getHeight());
        int covered = 0;
        // The view's box in each group's space, from its parent up.
        for (int k = last - 1; k >= 1; k--) {
            View child = chain.get(k + 1);
            ViewGroup group = (ViewGroup) chain.get(k);
            box.offset(child.getLeft() - group.getScrollX() + child.getTranslationX(),
                    child.getTop() - group.getScrollY() + child.getTranslationY());
            if (box.left >= 0 && box.top >= 0 && box.right <= group.getWidth() && box.bottom <= group.getHeight()
                    && opaque(group)) {
                covered = k;
                break;
            }
        }
        // A translucent group shows what is behind it through its background.
        for (int k = 0; k <= covered; k++) {
            if (chain.get(k).getAlpha() < 1) return 0;
        }
        return covered;
    }

    /** Whether `matrix` only moves (a translation, or nothing). */
    private static boolean movesOnly(android.graphics.Matrix matrix) {
        if (matrix.isIdentity()) return true;
        float[] m = new float[9];
        matrix.getValues(m);
        return m[android.graphics.Matrix.MSCALE_X] == 1 && m[android.graphics.Matrix.MSCALE_Y] == 1
                && m[android.graphics.Matrix.MSKEW_X] == 0 && m[android.graphics.Matrix.MSKEW_Y] == 0
                && m[android.graphics.Matrix.MPERSP_0] == 0 && m[android.graphics.Matrix.MPERSP_1] == 0
                && m[android.graphics.Matrix.MPERSP_2] == 1;
    }

    /** Whether `view`'s background paints every pixel of its box opaquely (and nothing clips it). */
    private static boolean opaque(View view) {
        android.graphics.drawable.Drawable background = Decor.under(view);
        if (background instanceof android.graphics.drawable.ColorDrawable) {
            return android.graphics.Color.alpha(((android.graphics.drawable.ColorDrawable) background).getColor()) == 255
                    && background.getColorFilter() == null;
        }
        if (background instanceof Decor && view instanceof Box) {
            Decor decor = (Decor) background;
            return Decor.Color.alpha(decor.fill) == 255 && !decor.rounded() && decor.masks.length == 0
                    && decor.clipPath == null;
        }
        return false;
    }

    /**
     * Whether `view` draws nothing but its own blurred backdrop (a layer of a
     * progressive blur). A backdrop behind it leaves it out: its backdrop node
     * holds everything behind it again, siblings like it included, so layers
     * stacked this way each drew the window again for every layer under them
     * (five layers of a progressive blur: 31 times, 37 ms of a Pixel 10 Pro's
     * RenderThread a frame in `prepareTree`). Later layers then blur what is
     * behind the stack rather than the blur of the layers under them, which
     * looks the same.
     */
    private static boolean onlyBlurs(View view) {
        if (view.getClass() != Box.class || !(Decor.under(view) instanceof Decor)) return false;
        Box box = (Box) view;
        return box.decor.onlyBackdrop() && box.getChildCount() == 0
                && !box.hasShader() && view.getForeground() == null;
    }

    /** Draws the blurred backdrop (the caller clips to the view's shape). */
    void draw(Canvas canvas) {
        if (canvas.isHardwareAccelerated() && node.hasDisplayList()) canvas.drawRenderNode(node);
    }
}
