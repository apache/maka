package com.longbridge.nsh;

import android.animation.Animator;
import android.animation.AnimatorListenerAdapter;
import android.annotation.SuppressLint;
import android.content.Context;
import android.graphics.Canvas;
import android.graphics.ColorFilter;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.PixelFormat;
import android.graphics.drawable.Drawable;
import android.util.TypedValue;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewParent;
import android.view.animation.DecelerateInterpolator;
import android.widget.FrameLayout;
import android.widget.Toolbar;
import java.util.ArrayList;
import java.util.List;

/**
 * `<stack>`: screens stacked natively, with a toolbar header per screen,
 * push / pop transitions and the back button (predictive back on
 * Android 14). The core lays every screen out at the stack's size, below
 * its header.
 */
@SuppressLint("ViewConstructor")
final class StackBox extends FrameLayout implements Node {
    final Mounter mounter;
    final int id;
    final Decor decor = new Decor();

    // `clipPath`: what it draws shows, and touches reach it and its
    // children, only inside it (`Decor.drawClipped`, `Decor.clipsOut`).
    @Override
    public void draw(android.graphics.Canvas canvas) {
        decor.drawClipped(canvas, this, () -> super.draw(canvas));
    }

    @Override
    public boolean dispatchTouchEvent(android.view.MotionEvent e) {
        if (retired) return false;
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
        return !decor.hasOuterShadows();
    }

    /** Deleted, and only its removal animation still shows it: touches go to the views below. */
    boolean retired;
    /** The app's screens, bottom to top. */
    final List<Integer> screens = new ArrayList<>();
    /** Screens the user popped natively, until the app removes them. */
    final List<Integer> popped = new ArrayList<>();
    /** The screens currently shown, bottom to top. */
    private final List<ScreenBox> shown = new ArrayList<>();
    private Animator transition;
    /**
     * The page the push {@link #transition} runs brings, and the one it covers, while it is a push: a pop of that page
     * turns it back ({@link #turnsBack}).
     */
    private ScreenBox pushUpper, pushLower;
    /** The page transition through a shader playing, if any. */
    private NavTransition navTransition;
    /** A page change through a shader waiting for its screens' layout, and the screens it leaves. */
    private android.view.ViewTreeObserver.OnPreDrawListener navPending;
    private List<ScreenBox> navLeaving;

    StackBox(Context context, Mounter mounter, int id) {
        super(context);
        this.mounter = mounter;
        this.id = id;
        setBackground(decor);
        setClipChildren(true);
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

    int depth() {
        return shown.size();
    }

    ScreenBox top() {
        return shown.isEmpty() ? null : shown.get(shown.size() - 1);
    }

    /** Shows the app's screens: pushes, pops or replaces as needed. */
    void reconcile() {
        List<ScreenBox> desired = new ArrayList<>();
        for (int s : screens) {
            if (popped.contains(s)) continue;
            View v = mounter.views.get(s);
            if (v instanceof ScreenBox) desired.add((ScreenBox) v);
        }
        if (desired.equals(shown)) return;
        // A change through a shader still running ends first: its screens
        // settle (one it removed is added again below if it comes back).
        finishNav();
        ScreenBox oldTop = top();
        ScreenBox newTop = desired.isEmpty() ? null : desired.get(desired.size() - 1);
        // The page on top leaves (a pop, a replace): its keyboard hides with the transition.
        if (oldTop != null && !desired.contains(oldTop)) mounter.hideKeyboardIn(oldTop);
        for (ScreenBox s : desired) {
            if (s.getParent() != this) {
                if (s.getParent() instanceof ViewGroup) ((ViewGroup) s.getParent()).removeView(s);
                addView(s, new LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT));
            }
        }
        // Order the children like the stack (top screen drawn last).
        for (ScreenBox s : desired) s.bringToFront();
        boolean pushing = !shown.isEmpty() && desired.size() >= shown.size() && !shown.contains(newTop);
        List<ScreenBox> leaving = new ArrayList<>(shown);
        leaving.removeAll(desired);
        // A pop slides the old top off over the screen it reveals (as the
        // back button's `pop` does), so it stays drawn above it until
        // `settle` removes it (#5298). Only the old top: another leaving
        // screen still showing from a slide this change cuts short stays
        // under the revealed one.
        if (!pushing && oldTop != null && leaving.contains(oldTop)) oldTop.bringToFront();
        shown.clear();
        shown.addAll(desired);
        if (backProgress >= 0) {
            if (oldTop == gestureUpper && newTop == gestureLower && leaving.contains(oldTop)) {
                // The app took out the page the user is dragging back: the
                // gesture goes on following the finger and ends this pop,
                // whether the finger lets go or gives up ({@link #backCancelled}).
                orphaned = leaving;
                outgoing = gestureUpper;
                syncBottomBar(true);
                return;
            }
            if (oldTop == gestureUpper && newTop == gestureUpper && desired.size() > 1
                    && desired.get(desired.size() - 2) == gestureLower) {
                // Only pages under the two the gesture moves changed: it goes on.
                for (ScreenBox s : leaving) {
                    s.setLayerType(LAYER_TYPE_NONE, null);
                    removeView(s);
                }
                syncBottomBar(false);
                return;
            }
            // Any other change ends the gesture's preview where it is. Letting
            // go then pops the dragged page only if it is on top by then.
            dragEnded = gestureUpper;
            abandonGesture();
        }
        // A pop of the page a push still brings turns that push back from where it got, without a jump.
        float from = !pushing && turnsBack(newTop, oldTop) ? placed : 0;
        if (transition != null) transition.cancel();
        if (oldTop == newTop || oldTop == null || newTop == null) {
            settle(leaving);
            syncBottomBar(false);
            return;
        }
        if (from == 0 && shaderAnimate(pushing ? oldTop : newTop, pushing ? newTop : oldTop, pushing, leaving,
                false)) {
            syncBottomBar(true);
            return;
        }
        int animation = pushing ? newTop.animation : oldTop.animation;
        if (animation == 2) {
            settle(leaving);
            tellAtOnce(pushing ? newTop : oldTop, !pushing);
            syncBottomBar(false);
            return;
        }
        animate(pushing ? oldTop : newTop, pushing ? newTop : oldTop, pushing, animation == 1, from, leaving, false);
        syncBottomBar(true);
    }

    /**
     * `upper` comes over `lower` (`push`) or goes from it through its
     * `transitionShader`, once the screens are laid out; false where none
     * runs (no shader, before Android 10, less motion). `started`: the page
     * already heard its transition start (a back gesture told it).
     */
    private boolean shaderAnimate(ScreenBox lower, ScreenBox upper, boolean push,
                                  List<ScreenBox> leaving, boolean started) {
        if (!NavTransition.wanted(mounter, upper.id)) return false;
        if (!started) tell(upper, Native.TRANSITION_START, !push);
        // What showed stays until the shader's first frame covers it.
        lower.setVisibility(push ? VISIBLE : INVISIBLE);
        upper.setVisibility(push ? INVISIBLE : VISIBLE);
        for (ScreenBox s : new ScreenBox[] {lower, upper}) {
            s.setTranslationX(0);
            s.setAlpha(1);
        }
        // The shader draws its own motion: no scrim or edge shadow from a back gesture's preview.
        depthCue(null, 0);
        View[] both = {lower, upper}, one = {lower};
        navLeaving = leaving;
        navPending = new android.view.ViewTreeObserver.OnPreDrawListener() {
            @Override
            public boolean onPreDraw() {
                getViewTreeObserver().removeOnPreDrawListener(this);
                if (navPending != this) return true;
                navPending = null;
                navLeaving = null;
                if (shown.isEmpty() || top() != (push ? upper : lower)) return true;
                NavTransition t = NavTransition.start(mounter, StackBox.this, id, upper.id, one, both,
                        !push, () -> {
                            lower.setVisibility(INVISIBLE);
                            upper.setVisibility(INVISIBLE);
                        }, () -> {
                            navTransition = null;
                            settle(leaving);
                            tell(upper, Native.TRANSITION_END, !push);
                        }, () -> {
                            navTransition = null;
                            ownMotion(lower, upper, push, leaving);
                        });
                // No picture, or no GPU: the page moves with its own
                // animation.
                if (t == null) ownMotion(lower, upper, push, leaving);
                else navTransition = t;
                return true;
            }
        };
        getViewTreeObserver().addOnPreDrawListener(navPending);
        invalidate();
        return true;
    }

    /** `upper` comes over `lower` (`push`) or goes from it with its own animation. */
    private void ownMotion(ScreenBox lower, ScreenBox upper, boolean push, List<ScreenBox> leaving) {
        if (upper.animation == 2) {
            settle(leaving);
            tell(upper, Native.TRANSITION_END, !push);
        } else {
            animate(lower, upper, push, upper.animation == 1, 0, leaving, true);
        }
    }

    /** Tells `page` its transition started, ended or was cancelled
     * (`kind`), when it listens; `closing`: it goes rather than comes. */
    private void tell(ScreenBox page, int kind, boolean closing) {
        if (mounter.wants(page.id, kind)) mounter.event(page.id, kind, null, closing ? 1 : 0, 0, 0);
    }

    /** A page that came or went at once: its transition starts and ends together. */
    private void tellAtOnce(ScreenBox page, boolean closing) {
        tell(page, Native.TRANSITION_START, closing);
        tell(page, Native.TRANSITION_END, closing);
    }

    /**
     * Ends the page change through a shader that runs, or waits for its
     * layout to start, at once: its screens settle where it ends (the ones
     * it leaves are removed), its frames go.
     */
    private void finishNav() {
        if (navPending != null) {
            getViewTreeObserver().removeOnPreDrawListener(navPending);
            List<ScreenBox> leaving = navLeaving;
            navPending = null;
            navLeaving = null;
            settle(leaving);
        }
        NavTransition t = navTransition;
        navTransition = null;
        if (t != null) t.finish();
    }

    /** Only the top screen is visible; covered screens are `GONE` and removed screens leave. */
    private void settle(List<ScreenBox> leaving) {
        for (ScreenBox s : leaving) {
            s.setLayerType(LAYER_TYPE_NONE, null);
            removeView(s);
        }
        for (int i = 0; i < shown.size(); i++) {
            ScreenBox s = shown.get(i);
            boolean top = i == shown.size() - 1;
            s.setTranslationX(0);
            s.setAlpha(1);
            s.setLayerType(LAYER_TYPE_NONE, null);
            s.setVisibility(top ? VISIBLE : GONE);
        }
        depthCue(null, 0);
        transition = null;
        pushUpper = pushLower = null;
        mounter.updateBack();
    }

    /**
     * Gives a sliding screen its layer ({@link #animate}), except a screen
     * showing a web view: the GL renderer draws a WebView in a layer through
     * an offscreen surface sized to its clip, and redraws the layer only
     * where it changed. When that part misses the web view (a counter
     * ticking above it while it loads), its clip is empty, the surface
     * cannot be made and the RenderThread crashes. Such a screen slides
     * without a layer; {@link WebBox} drops it for a web view added while
     * the screen slides.
     */
    static void slideLayer(View screen) {
        screen.setLayerType(showsWebView(screen) ? LAYER_TYPE_NONE : LAYER_TYPE_HARDWARE, null);
    }

    /** Whether `view` is a web view or has one below it. */
    static boolean showsWebView(View view) {
        if (view instanceof WebBox) return true;
        if (!(view instanceof ViewGroup)) return false;
        ViewGroup group = (ViewGroup) view;
        for (int i = 0; i < group.getChildCount(); i++) {
            if (showsWebView(group.getChildAt(i))) return true;
        }
        return false;
    }

    /**
     * Moves `upper` over `lower` (push) or away from it (pop), from
     * `progress` (0..1 of the way to the popped state). `started`: the page
     * already heard its transition start.
     */
    private void animate(ScreenBox lower, ScreenBox upper, boolean push, boolean fade, float progress,
                         List<ScreenBox> leaving, boolean started) {
        if (!started) tell(upper, Native.TRANSITION_START, !push);
        float w = getWidth();
        lower.setVisibility(VISIBLE);
        upper.setVisibility(VISIBLE);
        lower.setAlpha(1);
        upper.setAlpha(1);
        // Each screen is drawn into a layer once, then the slide only moves
        // the layers: drawing both pages every frame (their paths, shadows
        // and text) takes the RenderThread longer than a frame.
        slideLayer(lower);
        slideLayer(upper);
        android.animation.ValueAnimator a = android.animation.ValueAnimator.ofFloat(push ? 1 : progress, push ? 0 : 1);
        a.setDuration(push ? 300 : Math.round(300 * (1 - progress)));
        a.setInterpolator(new DecelerateInterpolator(1.5f));
        a.addUpdateListener(x -> place(lower, upper, (float) x.getAnimatedValue(), w, fade));
        a.addListener(new AnimatorListenerAdapter() {
            private boolean cancelled;

            @Override
            public void onAnimationCancel(Animator animation) {
                cancelled = true;
            }

            @Override
            public void onAnimationEnd(Animator animation) {
                if (!cancelled) settle(leaving);
                // Ended, or cut short by the next change: its motion is over.
                tell(upper, Native.TRANSITION_END, !push);
                if (!push) {
                    if (outgoing == upper) outgoing = null;
                    flightEnded(upper);
                    mounter.dropKept();
                }
            }
        });
        place(lower, upper, push ? 1 : progress, w, fade);
        transition = a;
        pushUpper = push ? upper : null;
        pushLower = push ? lower : null;
        a.start();
    }

    /** Whether a push still running brings {@code upper} over {@code lower}: a pop of it turns that push back. */
    private boolean turnsBack(ScreenBox lower, ScreenBox upper) {
        return pushUpper != null && pushUpper == upper && pushLower == lower && transition != null
                && transition.isRunning();
    }

    /**
     * `t` 0: `upper` covers the stack; 1: `upper` is gone. Slides move by
     * whole pixels: Skia keys the blurred masks of shadows on the subpixel
     * part of their position, so a fractional offset each frame blurs every
     * shadow the screens draw again, frame after frame.
     */
    private void place(View lower, View upper, float t, float w, boolean fade) {
        placed = t;
        // The heroes move with the value that moves the pages, in the same frame.
        if (flight != null && flight.page == upper) flight.progress(t);
        if (fade) {
            upper.setTranslationX(0);
            lower.setTranslationX(0);
            upper.setAlpha(1 - t);
            depthCue(null, 0);
        } else {
            upper.setTranslationX(Math.round(t * w));
            lower.setTranslationX(Math.round(-(1 - t) * w * 0.25f));
            depthCue(upper, t);
        }
    }

    // --- Depth ----------------------------------------------------------------

    /** The darkest the scrim over the page below a sliding page gets (`t` 0). */
    static final float SCRIM_ALPHA = 0.12f;
    /** The edge shadow's darkest alpha, right at the sliding page's leading edge. */
    static final float EDGE_SHADOW_ALPHA = 0.2f;
    /** How far the edge shadow reaches over the page below, in dp. */
    static final float EDGE_SHADOW_DP = 12;

    /** The page sliding over the one below (null: none), and how far it is off (`t` as in {@link #place}). */
    private View depthUpper;
    private float depthT;
    private final android.graphics.Paint scrimPaint = new android.graphics.Paint();
    private final android.graphics.Paint edgePaint = new android.graphics.Paint();
    private float edgeShadowWidth = -1;
    /** The display density the edge shadow's gradient was built for. */
    private float edgeShadowDensity;

    /**
     * Marks where a sliding page ends, as the platform's own page motion
     * does: the page below dims under a scrim and the sliding page casts a
     * shadow along its leading edge, both fading as it goes. Without them two
     * pages of one background read as a single surface cut in half (#5980).
     * The stack draws them between the two pages ({@link #drawChild}), so the
     * pages keep their layers and only the stack redraws each frame.
     */
    private void depthCue(View upper, float t) {
        if (depthUpper == upper && depthT == t) return;
        depthUpper = upper;
        depthT = t;
        invalidate();
    }

    /** The scrim and edge shadow's strength now (0: none), for tests. */
    float depthAmount() {
        return depthUpper == null ? 0 : 1 - Math.max(0, Math.min(1, depthT));
    }

    /** The heroes of a page the stack pops itself fly over both pages ({@link HeroFlight}). */
    @Override
    protected void dispatchDraw(Canvas canvas) {
        // Laid out for this frame: the page below the pop shows its views where they are.
        if (flight != null) flight.resolve();
        super.dispatchDraw(canvas);
        if (flight != null) flight.draw(canvas);
    }

    /** The heroes flying now (tests): null when none. */
    HeroFlight flight() {
        return flight;
    }

    @Override
    protected boolean drawChild(Canvas canvas, View child, long drawingTime) {
        if (child == depthUpper && child.getVisibility() == VISIBLE) drawDepth(canvas, child);
        return super.drawChild(canvas, child, drawingTime);
    }

    private void drawDepth(Canvas canvas, View upper) {
        float amount = depthAmount();
        float edge = upper.getLeft() + upper.getTranslationX();
        if (amount <= 0 || edge <= 0) return;
        float top = upper.getTop() + upper.getTranslationY(), bottom = upper.getBottom() + upper.getTranslationY();
        scrimPaint.setColor(android.graphics.Color.argb(Math.round(255 * SCRIM_ALPHA * amount), 0, 0, 0));
        canvas.drawRect(0, top, edge, bottom, scrimPaint);
        float density = getResources().getDisplayMetrics().density;
        if (edgeShadowWidth < 0 || density != edgeShadowDensity) {
            edgeShadowDensity = density;
            edgeShadowWidth = TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, EDGE_SHADOW_DP,
                    getResources().getDisplayMetrics());
            int dark = android.graphics.Color.argb(Math.round(255 * EDGE_SHADOW_ALPHA), 0, 0, 0);
            // Eases off rather than fading linearly, like a soft shadow's falloff.
            edgePaint.setShader(new android.graphics.LinearGradient(-edgeShadowWidth, 0, 0, 0,
                    new int[] {0, android.graphics.Color.argb(Math.round(255 * EDGE_SHADOW_ALPHA * 0.3f), 0, 0, 0), dark},
                    new float[] {0, 0.6f, 1}, android.graphics.Shader.TileMode.CLAMP));
        }
        edgePaint.setAlpha(Math.round(255 * amount));
        int saved = canvas.save();
        canvas.translate(edge, 0);
        canvas.drawRect(-Math.min(edgeShadowWidth, edge), top, 0, bottom, edgePaint);
        canvas.restoreToCount(saved);
    }

    /** Whether any shown screen in this stack hides the bottom tab bar. */
    boolean hidesBottomBar() {
        for (ScreenBox s : shown) {
            if (s.hidesBottomBar) return true;
        }
        return false;
    }

    /** Updates nearby {@link TabBarComponent}s when this stack is currently visible. */
    void syncBottomBar(boolean animated) {
        if (!isVisibleStack() || !isAttachedToWindow()) return;
        List<TabBarComponent> bars = new ArrayList<>();
        ViewParent ancestor = getParent();
        for (int step = 0; step < 6 && ancestor instanceof View; step++) {
            View view = (View) ancestor;
            collectTabBars(view, 4, bars);
            if (!bars.isEmpty() || view instanceof NshView) break;
            ancestor = view.getParent();
        }
        if (bars.isEmpty()) return;
        boolean hidden = hidesBottomBar();
        for (TabBarComponent bar : bars) bar.setNavigationHidden(hidden, animated);
    }

    private static void collectTabBars(View view, int depth, List<TabBarComponent> out) {
        if (depth == 0 || view.getVisibility() != VISIBLE || !(view instanceof ViewGroup)) return;
        ViewGroup group = (ViewGroup) view;
        for (int i = 0; i < group.getChildCount(); i++) {
            View child = group.getChildAt(i);
            if (child.getVisibility() != VISIBLE) continue;
            if (child instanceof ComponentBox && ((ComponentBox) child).component instanceof TabBarComponent) {
                out.add((TabBarComponent) ((ComponentBox) child).component);
            } else {
                collectTabBars(child, depth - 1, out);
            }
        }
    }

    // --- Back -----------------------------------------------------------------

    /** Whether the back button pops a screen of this stack. */
    boolean canPop() {
        ScreenBox top = top();
        return shown.size() > 1 && top != null && !top.preventBack && isVisibleStack();
    }

    /** Whether the top screen keeps the user (`popOnBack` false): back only tells JS. */
    boolean preventsBack() {
        ScreenBox top = top();
        return top != null && top.preventBack && isVisibleStack();
    }

    /**
     * Whether this stack is currently shown with non-empty frames across its
     * ancestor chain (`display: none`, a tab not selected, lays out at no
     * size, which `isShown` does not see). The frames are the core's
     * (`Box.Frame`), set when a batch lands: a screen just added has not been
     * measured yet, and the views the platform places between (screens, a
     * scroll view's content) have none.
     */
    boolean isVisibleStack() {
        if (!isShown()) return false;
        for (ViewParent p = this; p instanceof View && !(p instanceof NshView); p = p.getParent()) {
            if (((View) p).getLayoutParams() instanceof Box.Frame) {
                Box.Frame f = (Box.Frame) ((View) p).getLayoutParams();
                if (f.right <= f.left || f.bottom <= f.top) return false;
            }
        }
        return true;
    }

    /** Whether a back gesture may drag the top screen away (`popOnSwipe`). */
    boolean canSwipe() {
        ScreenBox top = top();
        return canPop() && top.gestureEnabled;
    }

    /**
     * The back button, the toolbar's arrow or a finished back gesture: the
     * top screen hears of it (`onBackPress`) when it listens, and pops
     * unless it keeps the user (`popOnBack` false).
     */
    void back() {
        ScreenBox top = top();
        if (top == null || !isVisibleStack()) return;
        if (mounter.wants(top.id, Native.BACK_REQUEST)) mounter.event(top.id, Native.BACK_REQUEST);
        if (!top.preventBack) pop();
    }

    /** The finger's progress in the back gesture under way, or -1 when none is. */
    private float backProgress = -1;
    /** The pages of the back gesture under way: the one it drags away and the one it uncovers. */
    private ScreenBox gestureUpper, gestureLower;
    /** The app took the gesture's page out while it ran ({@link #reconcile}): the screens it leaves. */
    private List<ScreenBox> orphaned;
    /**
     * That page, still shown leaving: with the finger, then on its own to the end of its pop. The app deleting its
     * views meanwhile leaves them in place until it is gone ({@link #keeps}).
     */
    private ScreenBox outgoing;
    /**
     * The page of a back gesture a change of the app's stack, or its back, ended before the finger let go (a
     * release that pops it itself sets it too, for a moment). Letting go pops that page as the back button does
     * when it is on top then, and nothing otherwise ({@link #backInvoked}), whatever the app changed between: one
     * gesture pops at most the page it dragged.
     */
    private ScreenBox dragEnded;
    /** The pages going back into place after the user gave up a back gesture. */
    private Animator backCancel;
    /** Where the pages were last placed ({@link #place}'s `t`): how far a pop that goes on from there already is. */
    private float placed;
    /** The heroes flying with the page being popped, if any. */
    private HeroFlight flight;

    /**
     * Predictive back: the gesture started. A page that fades (`fade`, `shared`) fades with the finger, the
     * others slide part of the way; the heroes of a `shared` page start back into their sources.
     */
    void backStarted() {
        dragEnded = null;
        if (backCancel != null) backCancel.end();
        if (!canSwipe() || transition != null || navTransition != null || navPending != null) return;
        backProgress = 0;
        ScreenBox lower = shown.get(shown.size() - 2), upper = top();
        gestureUpper = upper;
        gestureLower = lower;
        lower.setVisibility(VISIBLE);
        lower.setAlpha(1);
        // As in `animate`: the screens follow the finger as layers.
        slideLayer(lower);
        slideLayer(upper);
        startFlight(upper, lower, 0);
        place(lower, upper, 0, getWidth(), upper.animation == 1);
        tell(upper, Native.TRANSITION_START, true);
    }

    /** Predictive back: the finger moved (`progress` 0..1). */
    void backProgressed(float progress) {
        if (backProgress < 0) return;
        backProgress = progress;
        // A fade follows the finger all the way; a slide part of the way, like the system animation.
        boolean fade = gestureUpper.animation == 1;
        place(gestureLower, gestureUpper, fade ? progress : progress * 0.4f, getWidth(), fade);
    }

    /**
     * Predictive back: the gesture was abandoned, or let go without popping this stack (a modal or the app's
     * listener took the press, or the page keeps the user): the page goes back into place.
     */
    void backCancelled() {
        dragEnded = null;
        if (backProgress < 0) return;
        backProgress = -1;
        ScreenBox lower = gestureLower, upper = gestureUpper;
        gestureUpper = gestureLower = null;
        boolean fade = upper.animation == 1;
        if (orphaned != null) {
            // The app already took the page out: it goes on leaving, from
            // where the finger left it, and its heroes with it.
            List<ScreenBox> leaving = orphaned;
            orphaned = null;
            animate(lower, upper, false, fade, placed, leaving, true);
            return;
        }
        List<ScreenBox> none = new ArrayList<>();
        android.animation.ValueAnimator a = android.animation.ValueAnimator.ofFloat(placed, 0);
        a.setDuration(200);
        a.addUpdateListener(x -> place(lower, upper, (float) x.getAnimatedValue(), getWidth(), fade));
        a.addListener(new AnimatorListenerAdapter() {
            @Override
            public void onAnimationEnd(Animator animation) {
                if (backCancel == animation) backCancel = null;
                flightEnded(upper);
                settle(none);
            }
        });
        backCancel = a;
        a.start();
        tell(upper, Native.GESTURE_CANCEL, true);
    }

    /**
     * Predictive back: the finger let go to go back. When the app already took the gesture's page out, this ends
     * that pop (true). When the app's change or back ended the gesture, it pops nothing (true) unless the dragged
     * page is on top ({@link #dragEnded}). Otherwise the press goes on as the back button's.
     */
    boolean backInvoked() {
        if (dragEnded != null) {
            ScreenBox dragged = dragEnded;
            dragEnded = null;
            return top() != dragged;
        }
        if (backProgress < 0 || orphaned == null) return false;
        backProgress = -1;
        ScreenBox lower = gestureLower, upper = gestureUpper;
        gestureUpper = gestureLower = null;
        List<ScreenBox> leaving = orphaned;
        orphaned = null;
        animate(lower, upper, false, upper.animation == 1, placed, leaving, true);
        return true;
    }

    /** A change of the app's stack during a back gesture: the preview stops where it is and the gesture is over. */
    private void abandonGesture() {
        ScreenBox upper = gestureUpper;
        backProgress = -1;
        gestureUpper = gestureLower = null;
        dropOrphaned(upper);
        if (upper != null) flightEnded(upper);
        mounter.dropKept();
    }

    /**
     * Another change of the stack (the app's, or a pop) comes while the gesture still moves a page the app took
     * out ({@code dragged}): that page leaves at once, as a settled pop leaves it, and the gesture is over
     * ({@link #dragEnded}).
     */
    private void dropOrphaned(ScreenBox dragged) {
        if (orphaned == null) return;
        for (ScreenBox s : orphaned) {
            // One the app brought back is shown again: the change places it.
            if (shown.contains(s)) continue;
            s.setLayerType(LAYER_TYPE_NONE, null);
            removeView(s);
        }
        orphaned = null;
        outgoing = null;
        dragEnded = dragged;
        // The views the app deleted in it meanwhile go with it.
        mounter.dropKept();
    }

    /**
     * Whether {@code page} still shows leaving although the app may have taken it out: it follows the back gesture
     * after the app took it out, or its heroes fly. The mounter detaches the views the app deletes meanwhile only
     * once it is gone ({@link Mounter#dropKept}): the page would vanish mid-motion, and a flight records the views
     * a hero holds by reference, so they would vanish from it too.
     */
    boolean keeps(ScreenBox page) {
        return page == outgoing || (flight != null && flight.page == page);
    }

    /** Whether it keeps any page ({@link #keeps}). */
    boolean keepsAny() {
        return outgoing != null || flight != null;
    }

    /**
     * Out of the window mid-gesture (its view moved to another activity), the gesture may never hear its end: it is
     * given up, and with a flight still running it ends at once, the real views shown again.
     */
    @Override
    protected void onDetachedFromWindow() {
        if (backProgress >= 0) backCancelled();
        if (backCancel != null) backCancel.end();
        // As in `pop()`: `end()` on an animator not running starts and ends it again.
        if (flight != null && transition != null && transition.isRunning()) transition.end();
        if (flight != null) flightEnded(flight.page);
        mounter.dropKept();
        super.onDetachedFromWindow();
    }

    /**
     * Starts the flight of `upper`'s heroes into `lower`, from where they are, with the pop `from` of the way already
     * (a pop that turns the push back), ending one still running first. None flies before
     * Android 10 (render nodes are not public) or for a page that leaves through its `transitionShader`, which
     * takes the place of its animation: there the core moves the sources once the app takes the page out, as for
     * a pop the app makes.
     */
    private void startFlight(ScreenBox upper, ScreenBox lower, float from) {
        if (flight != null) flightEnded(flight.page);
        flight = android.os.Build.VERSION.SDK_INT >= 29 && !NavTransition.wanted(mounter, upper.id)
                ? HeroFlight.start(this, upper, lower, from)
                : null;
    }

    /**
     * The flight of `page`'s heroes is over (landed, back on the page, or cut short): the real views show again. A
     * pop the stack made itself then tells the core the heroes are back, and the page that it was dismissed, in
     * that order, however many heroes flew: one that did not show at both ends leaves with the page, its source
     * staying put, rather than the core moving that source from the hero once the app takes the page out. A page the app took out during the flight (popping it itself meanwhile, or during the gesture)
     * moved its sources from the heroes already: those moves end at once, and the page, gone, hears nothing.
     */
    private void flightEnded(ScreenBox page) {
        HeroFlight f = flight;
        if (f == null || f.page != page) return;
        flight = null;
        boolean gone = !popped.contains(page.id) && !screens.contains(page.id);
        f.end(gone);
        if (f.returning && !gone) {
            mounter.heroesReturned(page.id);
            mounter.event(page.id, Native.DISMISS);
        }
        mounter.dropKept();
    }

    /**
     * The back button (or a completed back gesture): pops the top screen. A push or pop still running ends first, so
     * one animator moves the pages: a push of the top screen turns back from where it got, any other lands.
     */
    void pop() {
        if (backCancel != null) backCancel.end();
        if (!canPop()) return;
        // A change through a shader still running ends first.
        finishNav();
        ScreenBox upper = top();
        ScreenBox lower = shown.get(shown.size() - 2);
        mounter.hideKeyboardIn(upper);
        boolean gesture = backProgress >= 0 && upper == gestureUpper;
        boolean turning = !gesture && turnsBack(lower, upper);
        // From where the gesture or the push left the pages: a fade's alpha, a slide's offset.
        float progress = gesture || turning ? placed : 0;
        // One that ended or was cancelled is left alone: `end()` on an animator not running starts and ends it again.
        if (transition != null && transition.isRunning()) {
            // The push stops where it got; another transition settles where it was going (a page it took off goes).
            if (turning) transition.cancel();
            else transition.end();
        }
        ScreenBox dragged = gestureUpper;
        backProgress = -1;
        gestureUpper = gestureLower = null;
        dropOrphaned(dragged);
        // The gesture's page goes: the app's back (`Command::Back`) ended the gesture, and letting go then pops
        // nothing more. A release that comes here clears it right after: the back callback then calls
        // `backCancelled`.
        if (gesture) dragEnded = upper;
        shown.remove(shown.size() - 1);
        popped.add(upper.id);
        List<ScreenBox> leaving = new ArrayList<>();
        leaving.add(upper);
        // The back button and the toolbar's arrow fly the heroes too.
        if (!gesture) startFlight(upper, lower, progress);
        else if (flight != null && flight.page != upper) flightEnded(flight.page);
        HeroFlight heroes = flight;
        if (heroes != null) heroes.returning = true;
        if (heroes == null && progress == 0 && shaderAnimate(lower, upper, false, leaving, gesture)) {
            syncBottomBar(true);
        } else if (upper.animation == 2) {
            settle(leaving);
            if (gesture) tell(upper, Native.TRANSITION_END, true);
            else tellAtOnce(upper, true);
            flightEnded(upper);
            syncBottomBar(false);
        } else {
            animate(lower, upper, false, upper.animation == 1, progress, leaving, gesture);
            syncBottomBar(true);
        }
        // With heroes in flight the page is dismissed when they land
        // (`flightEnded`): it stays for the app until then, so the app
        // taking it out cannot pull the views the flight draws.
        if (heroes == null) mounter.event(upper.id, Native.DISMISS);
    }

    // --- Screens --------------------------------------------------------------

    /** One screen: the core's root view plus a toolbar for its header. */
    @SuppressLint("ViewConstructor")
    static final class ScreenBox extends ViewGroup implements Node {
        final int id;
        final Box root;
        /** Made again for another display density ({@link #makeToolbar}). */
        Toolbar toolbar;
        int animation;
        boolean hidesBottomBar;
        /** `ScreenOptions.heroLinks`: the heroes a pop of this page flies back ({@link HeroFlight}). */
        int[] heroLinks = Mounter.NO_HERO_LINKS;
        boolean gestureEnabled = true;
        /** `popOnBack` false: the back buttons only send `onBackPress`. */
        boolean preventBack;
        private BackArrow arrow;
        /**
         * The title when the page has a `headerLeft` and a plain `title`: the
         * toolbar lays its own title out before the views it holds, so the
         * leading item would land after the title. This one is a view styled
         * as the toolbar's title, in {@link #leadRow} after the leading item.
         */
        private final android.widget.TextView leadTitle;
        /**
         * The leading item and {@link #leadTitle}, side by side, as one view of
         * the toolbar: the row mirrors itself in RTL and measures the item
         * before the title, which the toolbar's own views do not (it measures
         * them in order but lays them out reversed in RTL).
         */
        private final HeaderRow leadRow;
        /** The toolbar's start content inset from its theme, kept for a page without a leading item. */
        private int themeInsetStart;
        /**
         * The title when the page centers it (`headerTitleAlign` "center"): the
         * toolbar's own title always starts at the leading edge, while a view it
         * holds with a centered gravity sits midway, between the items on either side.
         */
        private final android.widget.TextView centerTitle;
        private final Mounter mounter;
        /** The toolbar's gap above the bar (the status bar's height, in px), kept for a safe-area change. */
        private int barTop;
        /** The header's colors as configured (0: the theme's), kept for an appearance change. */
        private int tint, background, titleColor;
        private boolean transparent, backgroundOnScroll, scrolled;
        /** The toolbar's current drawn background color and running cross-fade animator, if any. */
        private int toolbarColor;
        private android.animation.ValueAnimator toolbarColorAnim;
        /** The scroll view followed when {@code transparent && backgroundOnScroll}. */
        private ScrollBox followedScroll;

        ScreenBox(Context context, Mounter mounter, int id) {
            super(context);
            this.id = id;
            this.mounter = mounter;
            root = new Box(context, mounter, id);
            addView(root);
            makeToolbar();
            leadTitle = new android.widget.TextView(context);
            leadTitle.setSingleLine(true);
            leadTitle.setEllipsize(android.text.TextUtils.TruncateAt.END);
            leadRow = new HeaderRow(context);
            leadRow.setGravity(android.view.Gravity.CENTER_VERTICAL);
            centerTitle = new android.widget.TextView(context);
            centerTitle.setSingleLine(true);
            centerTitle.setEllipsize(android.text.TextUtils.TruncateAt.END);
            titleStyle();
            colors();
        }

        /**
         * The toolbar and its up arrow for the display's density. A toolbar reads its insets, its title's margins and
         * its navigation button's size from the theme in pixels when it is made, and has no way to read them again.
         */
        private void makeToolbar() {
            Toolbar old = toolbar;
            toolbar = new Toolbar(getContext());
            arrow = new BackArrow(mounter.density);
            themeInsetStart = toolbar.getContentInsetStart();
            toolbar.setNavigationOnClickListener(v -> {
                if (getParent() instanceof StackBox) ((StackBox) getParent()).back();
            });
            int at = old == null ? -1 : indexOfChild(old);
            if (old != null) {
                old.removeAllViews();
                removeView(old);
            }
            addView(toolbar, at, new ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0));
        }

        /** Applies the last {@link #configure} again, to a toolbar made since. */
        private Runnable configured;

        /** The configuration {@link #titleStyle} read its style in. */
        private android.content.res.Configuration styledIn;

        /**
         * Styles the titles as the toolbar's own title, from the same theme (a
         * host's toolbarStyle, the device's font). A text appearance is
         * resolved when it is set, and its size depends on the configuration:
         * smaller in landscape, larger with a larger font scale. The activity
         * keeps its views through those changes, so the titles are styled
         * again when the configuration they were styled in no longer holds.
         */
        private void titleStyle() {
            styledIn = new android.content.res.Configuration(getResources().getConfiguration());
            android.content.res.TypedArray style = getContext().obtainStyledAttributes(null,
                    new int[] {android.R.attr.titleTextAppearance}, android.R.attr.toolbarStyle, 0);
            int appearance = style.getResourceId(0, android.R.style.TextAppearance_Material_Widget_Toolbar_Title);
            style.recycle();
            // The toolbar's own title (a page with a plain title and no leading item).
            toolbar.setTitleTextAppearance(getContext(), appearance);
            leadTitle.setTextAppearance(appearance);
            centerTitle.setTextAppearance(appearance);
            // The gap to the leading item is the title's own padding: a margin on a
            // toolbar's view left no gap on an API 35 emulator.
            leadTitle.setPaddingRelative(Math.round(16 * mounter.density), 0, 0, 0);
        }

        /** Styles the titles again if the configuration changed since (a text appearance resets their colors). */
        private void restyle() {
            android.content.res.Configuration config = getResources().getConfiguration();
            if (styledIn.diff(config) == 0) return;
            boolean rescaled = styledIn.densityDpi != config.densityDpi;
            if (rescaled) makeToolbar();
            titleStyle();
            colors();
            if (rescaled && configured != null) configured.run();
        }

        @Override
        protected void onConfigurationChanged(android.content.res.Configuration config) {
            super.onConfigurationChanged(config);
            restyle();
        }

        /** A screen out of the window misses configuration changes: one coming back catches up. */
        @Override
        protected void onAttachedToWindow() {
            super.onAttachedToWindow();
            restyle();
            if (transparent && backgroundOnScroll) followContentScroll();
        }

        @Override
        protected void onDetachedFromWindow() {
            detachScroll();
            super.onDetachedFromWindow();
        }

        /**
         * The theme's colors in the appearance shown: the system's default theme
         * for that appearance (as {@code SystemUi}'s dialogs take), or the host
         * activity's theme when embedded in a host whose theme already matches.
         */
        private Context themed() {
            boolean night = mounter.night();
            int hostBackground = mounter.appearance == 0 && !mounter.ownsSystemBars
                    ? themeColor(getContext(), android.R.attr.colorBackground, 0xffffffff)
                    : 0;
            int overlay = ScreenTheme.overlay(mounter.appearance, mounter.ownsSystemBars, night, hostBackground);
            return overlay == 0 ? getContext() : new android.view.ContextThemeWrapper(getContext(), overlay);
        }

        /** The toolbar's opaque background color: what the page set, else the theme's. */
        private int opaqueToolbarColor(Context theme) {
            return background != 0 ? background : themeColor(theme, android.R.attr.colorBackground, mounter.night() ? 0xff121212 : 0xffffffff);
        }

        /** Colors the screen and its header: what the page set, else the theme's. */
        private void colors() {
            Context theme = themed();
            boolean night = mounter.night();
            int themeBg = themeColor(theme, android.R.attr.colorBackground, night ? 0xff121212 : 0xffffffff);
            setBackgroundColor(themeBg);
            int primary = themeColor(theme, android.R.attr.textColorPrimary, night ? 0xffffffff : 0xff1f2328);
            toolbar.setTitleTextColor(titleColor != 0 ? titleColor : primary);
            leadTitle.setTextColor(titleColor != 0 ? titleColor : primary);
            centerTitle.setTextColor(titleColor != 0 ? titleColor : primary);
            int opaque = background != 0 ? background : themeBg;
            applyToolbarColor(HeaderScroll.toolbarBackground(transparent, backgroundOnScroll, scrolled, opaque), false);
            arrow.setColor(tint != 0 ? tint : primary);
        }

        /** Updates the toolbar background, optionally cross-fading on scroll. */
        private void applyToolbarColor(int target, boolean animated) {
            if (toolbarColorAnim != null) {
                toolbarColorAnim.cancel();
                toolbarColorAnim = null;
            }
            if (!animated || toolbarColor == target) {
                toolbarColor = target;
                toolbar.setBackgroundColor(target);
                return;
            }
            // Cross-fade with matching RGB when going to/from transparent (0)
            // so the color never flashes through black mid-fade.
            int from = toolbarColor == 0 ? (target & 0x00ffffff) : toolbarColor;
            int to = target == 0 ? (toolbarColor & 0x00ffffff) : target;
            android.animation.ValueAnimator a = android.animation.ValueAnimator.ofArgb(from, to);
            a.setDuration(150);
            a.addUpdateListener(anim -> {
                toolbarColor = (int) anim.getAnimatedValue();
                toolbar.setBackgroundColor(toolbarColor);
            });
            a.addListener(new AnimatorListenerAdapter() {
                @Override
                public void onAnimationEnd(Animator animation) {
                    if (toolbarColorAnim == a) {
                        toolbarColorAnim = null;
                        toolbarColor = target;
                        toolbar.setBackgroundColor(target);
                    }
                }
            });
            toolbarColorAnim = a;
            a.start();
        }

        /** Updates whether content has scrolled under the transparent header. */
        private void setScrolled(boolean nowScrolled, boolean animated) {
            if (scrolled == nowScrolled) return;
            scrolled = nowScrolled;
            if (!transparent || !backgroundOnScroll) return;
            int target = HeaderScroll.toolbarBackground(true, true, scrolled, opaqueToolbarColor(themed()));
            applyToolbarColor(target, animated);
        }

        /** Detaches from any followed scroll view and cancels a running fade. */
        void detachScroll() {
            if (toolbarColorAnim != null) {
                toolbarColorAnim.cancel();
                toolbarColorAnim = null;
            }
            if (followedScroll != null) {
                followedScroll.headerScrollListener = null;
                followedScroll = null;
            }
        }

        /**
         * With {@code headerTransparent && headerBackgroundOnScroll}, watches
         * the largest visible vertical {@link ScrollBox} starting at the top of
         * {@link #root}, outside nested scroll views and stacks.
         */
        void followContentScroll() {
            ScrollBox found = transparent && backgroundOnScroll ? scrollUnderHeader(root, mounter.density) : null;
            if (found != followedScroll) {
                if (followedScroll != null) followedScroll.headerScrollListener = null;
                followedScroll = found;
                if (followedScroll != null) {
                    followedScroll.headerScrollListener = y -> setScrolled(HeaderScroll.isScrolled(y), true);
                }
            }
            boolean nowScrolled = followedScroll != null && HeaderScroll.isScrolled(followedScroll.hostScrollY());
            setScrolled(nowScrolled, false);
        }

        /** Finds the largest visible vertical {@link ScrollBox} starting at the top of {@code root}. */
        private static ScrollBox scrollUnderHeader(ViewGroup root, float density) {
            int rootW = root.getWidth(), rootH = root.getHeight();
            if (rootW <= 0 || rootH <= 0) return null;
            ScrollBox best = null;
            float bestArea = 0;
            java.util.ArrayDeque<ViewGroup> queue = new java.util.ArrayDeque<>();
            queue.add(root);
            while (!queue.isEmpty()) {
                ViewGroup parent = queue.poll();
                for (int i = 0; i < parent.getChildCount(); i++) {
                    View child = parent.getChildAt(i);
                    if (child.getVisibility() != VISIBLE || child.getAlpha() <= 0f) continue;
                    if (child instanceof StackBox) continue;
                    if (child instanceof ScrollBox) {
                        ScrollBox scroll = (ScrollBox) child;
                        if (scroll.horizontal) continue;
                        float left = 0, top = 0;
                        for (View v = scroll; v != null && v != root; v = v.getParent() instanceof View ? (View) v.getParent() : null) {
                            left += v.getLeft();
                            top += v.getTop();
                        }
                        float area = HeaderScroll.visibleAreaAtTop(
                                left, top, scroll.getWidth(), scroll.getHeight(), rootW, rootH, density);
                        if (area > bestArea) {
                            bestArea = area;
                            best = scroll;
                        }
                    } else if (child instanceof ViewGroup) {
                        queue.add((ViewGroup) child);
                    }
                }
            }
            return best;
        }

        /** The app's appearance changed (`setColorScheme`): the theme's colors follow it. */
        void appearanceChanged() {
            colors();
        }

        @Override
        public int nodeId() {
            return id;
        }

        @Override
        protected void onMeasure(int widthSpec, int heightSpec) {
            int w = MeasureSpec.getSize(widthSpec), h = MeasureSpec.getSize(heightSpec);
            setMeasuredDimension(w, h);
            // The core places the root; the toolbar spans the header area.
            Box.Frame f = Box.frame(root);
            root.measure(MeasureSpec.makeMeasureSpec(f.right - f.left, MeasureSpec.EXACTLY),
                    MeasureSpec.makeMeasureSpec(f.bottom - f.top, MeasureSpec.EXACTLY));
            toolbar.measure(MeasureSpec.makeMeasureSpec(w, MeasureSpec.EXACTLY),
                    MeasureSpec.makeMeasureSpec(toolbar.getLayoutParams().height, MeasureSpec.EXACTLY));
        }

        @Override
        protected void onLayout(boolean changed, int l, int t, int r, int b) {
            Box.Frame f = Box.frame(root);
            root.layout(f.left, f.top, f.right, f.bottom);
            toolbar.layout(0, 0, r - l, toolbar.getMeasuredHeight());
            if (transparent && backgroundOnScroll) followContentScroll();
        }

        /**
         * Pads the toolbar: the gap above the bar, and at the sides the view's
         * safe area, the insets the screen reports to its page. A navigation
         * bar or display cutout at a side (a phone in landscape with
         * three-button navigation) then does not cover the up arrow, the
         * title or the items, while the toolbar's background still spans the
         * full width. Called again when the safe area changes.
         */
        void padToolbar() {
            float d = mounter.density;
            toolbar.setPadding(Math.round(mounter.host.safeLeft() * d), barTop,
                    Math.round(mounter.host.safeRight() * d), 0);
        }

        /** Applies `encode.rs` `screen_config`. */
        void configure(Mounter m, String title, boolean shown, boolean transparent, boolean backgroundOnScroll,
                       int tint, int background, int titleColor, boolean backVisible, boolean gesture,
                       boolean preventBack, int animation, int left, int right, int titleView, float headerHeight,
                       boolean centered, boolean hidesBottomBar, boolean canGoBack, String backTitle) {
            configured = () -> configure(m, title, shown, transparent, backgroundOnScroll, tint, background, titleColor,
                    backVisible, gesture, preventBack, animation, left, right, titleView, headerHeight, centered,
                    hidesBottomBar, canGoBack, backTitle);
            this.animation = animation;
            this.hidesBottomBar = hidesBottomBar;
            this.gestureEnabled = gesture;
            this.preventBack = preventBack;
            float d = m.density;
            toolbar.setVisibility(shown ? VISIBLE : GONE);
            boolean titled = titleView < 0 && title != null && !title.isEmpty();
            boolean centerTitled = centered && titled;
            boolean leadTitled = !centered && titled && left >= 0 && m.views.get(left) != null;
            toolbar.setTitle(titleView >= 0 || leadTitled || centerTitled ? null : title);
            int height = Math.round(headerHeight * d);
            int bar = Math.round(56 * d);
            barTop = Math.max(0, height - bar);
            padToolbar();
            ViewGroup.LayoutParams p = toolbar.getLayoutParams();
            p.height = height;
            toolbar.setLayoutParams(p);
            this.tint = tint;
            this.background = background;
            this.titleColor = titleColor;
            this.transparent = transparent;
            this.backgroundOnScroll = backgroundOnScroll;
            if (!transparent || !backgroundOnScroll) {
                detachScroll();
                scrolled = false;
            }
            colors();
            if (transparent && backgroundOnScroll) followContentScroll();
            boolean up = backVisible && canGoBack;
            toolbar.setNavigationIcon(up ? arrow : null);
            toolbar.setNavigationContentDescription(up ? upDescription(backTitle) : null);
            // A leading item stands where the navigation icon would: the toolbar's
            // navigation button starts at the edge and centers its icon in it, so
            // the item starts LEADING_INSET from the edge instead of after the
            // theme's content inset (16dp), which is the gap kept for a title.
            boolean leads = !up && left >= 0 && m.views.get(left) != null;
            toolbar.setContentInsetsRelative(leads ? Math.round(LEADING_INSET * d) : themeInsetStart,
                    toolbar.getContentInsetEnd());
            // Header items: the core sized them; the toolbar places them. A `header`
            // slot (the whole bar where NSH draws it) is never placed: the toolbar is the bar.
            for (int i = toolbar.getChildCount() - 1; i >= 0; i--) {
                View child = toolbar.getChildAt(i);
                if (child instanceof Box || child == leadRow || child == centerTitle) toolbar.removeViewAt(i);
            }
            leadRow.removeAllViews();
            if (leadTitled) {
                // The toolbar measures the views it holds in order: the trailing item
                // first, so a long title is cut short rather than pushing it off.
                add(m, right, android.view.Gravity.END);
                View item = m.views.get(left);
                if (item.getParent() instanceof ViewGroup) ((ViewGroup) item.getParent()).removeView(item);
                int[] size = m.headerSizes.get(left);
                leadRow.addView(item, new android.widget.LinearLayout.LayoutParams(
                        Math.max(1, size != null ? size[0] : 1), Math.max(1, size != null ? size[1] : 1)));
                leadTitle.setText(title);
                leadRow.addView(leadTitle, new android.widget.LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT));
                toolbar.addView(leadRow, new Toolbar.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT,
                        ViewGroup.LayoutParams.WRAP_CONTENT, android.view.Gravity.START | android.view.Gravity.CENTER_VERTICAL));
            } else {
                add(m, left, android.view.Gravity.START);
                if (!centered) add(m, titleView, android.view.Gravity.START);
                add(m, right, android.view.Gravity.END);
                // Centered, the title comes last: the toolbar measures the views it holds
                // in order, so a long plain title gets what the items on either side leave
                // and is cut short between them. A `headerTitle` view keeps the size the
                // core laid it out at.
                if (centered) add(m, titleView, android.view.Gravity.CENTER_HORIZONTAL);
                if (centerTitled) {
                    centerTitle.setText(title);
                    toolbar.addView(centerTitle, new Toolbar.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT,
                            ViewGroup.LayoutParams.WRAP_CONTENT,
                            android.view.Gravity.CENTER_HORIZONTAL | android.view.Gravity.CENTER_VERTICAL));
                }
            }
        }

        /**
         * What the up arrow reads as: the `headerBackTitle` of the screen it
         * leads back to, else the system's own words for it (the action
         * bar's, not in the public resources).
         */
        private static CharSequence upDescription(String backTitle) {
            if (backTitle != null) return backTitle;
            android.content.res.Resources system = android.content.res.Resources.getSystem();
            int up = system.getIdentifier("action_bar_up_description", "string", "android");
            return up != 0 ? system.getString(up) : null;
        }

        private void add(Mounter m, int itemId, int gravity) {
            if (itemId < 0) return;
            View item = m.views.get(itemId);
            if (item == null) return;
            if (item.getParent() instanceof ViewGroup) ((ViewGroup) item.getParent()).removeView(item);
            int[] size = m.headerSizes.get(itemId);
            int w = size != null ? size[0] : 1, h = size != null ? size[1] : 1;
            Toolbar.LayoutParams p = new Toolbar.LayoutParams(Math.max(1, w), Math.max(1, h), gravity | android.view.Gravity.CENTER_VERTICAL);
            // An end margin: in RTL the Toolbar lays END items out from the left edge.
            if (gravity == android.view.Gravity.END) p.setMarginEnd(Math.round(12 * m.density));
            toolbar.addView(item, p);
        }

        /**
         * Where a page's leading header item starts (dp): Material's top app
         * bar puts its 48dp navigation target 4dp from the edge.
         */
        private static final float LEADING_INSET = 4;

        /** The row holding a page's leading header item and its title (see {@link #leadRow}). */
        static final class HeaderRow extends android.widget.LinearLayout {
            HeaderRow(Context context) {
                super(context);
            }
        }

        private static int themeColor(Context context, int attr, int fallback) {
            TypedValue v = new TypedValue();
            if (!context.getTheme().resolveAttribute(attr, v, true)) return fallback;
            if (v.resourceId != 0) {
                try {
                    return context.getColorStateList(v.resourceId).getDefaultColor();
                } catch (Exception e) {
                    return fallback;
                }
            }
            return v.data;
        }
    }

    /** Material's "arrow back" icon, drawn from its path. */
    static final class BackArrow extends Drawable {
        private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Path path = new Path();
        private final int size;

        BackArrow(float density) {
            size = Math.round(24 * density);
            float s = density;
            // M20,11H7.83l5.59-5.59L12,4l-8,8 8,8 1.41-1.41L7.83,13H20v-2z
            path.moveTo(20 * s, 11 * s);
            path.lineTo(7.83f * s, 11 * s);
            path.lineTo(13.42f * s, 5.41f * s);
            path.lineTo(12 * s, 4 * s);
            path.lineTo(4 * s, 12 * s);
            path.lineTo(12 * s, 20 * s);
            path.lineTo(13.41f * s, 18.59f * s);
            path.lineTo(7.83f * s, 13 * s);
            path.lineTo(20 * s, 13 * s);
            path.close();
        }

        void setColor(int color) {
            paint.setColor(color);
            invalidateSelf();
        }

        @Override
        public void draw(Canvas canvas) {
            canvas.save();
            canvas.translate(getBounds().left, getBounds().top);
            canvas.drawPath(path, paint);
            canvas.restore();
        }

        @Override
        public int getIntrinsicWidth() {
            return size;
        }

        @Override
        public int getIntrinsicHeight() {
            return size;
        }

        @Override
        public void setAlpha(int alpha) {}

        @Override
        public void setColorFilter(ColorFilter filter) {}

        @Override
        @SuppressWarnings("deprecation")
        public int getOpacity() {
            return PixelFormat.TRANSLUCENT;
        }
    }
}
