package com.longbridge.nsh;

import android.annotation.TargetApi;
import android.graphics.Canvas;
import android.graphics.Matrix;
import android.graphics.Outline;
import android.graphics.RecordingCanvas;
import android.graphics.RectF;
import android.graphics.RenderNode;
import android.os.Build;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewParent;
import java.util.ArrayList;
import java.util.List;

/**
 * The heroes of a page with {@code animation="shared"} going back into the views they came from while the stack pops
 * the page itself (the back gesture, the back button, the toolbar's arrow). The core pairs them, as it would for a
 * pop the app makes ({@link StackBox.ScreenBox#heroLinks}); the stack moves them with the value that moves the
 * pages ({@link #progress}), so they follow the finger in the same frame and go on from where they are when it lets
 * go or gives up.
 *
 * <p>Each hero is recorded once, the first time the stack draws the flight ({@link #resolve}), into a render node the
 * stack draws over both pages; a frame only sets the nodes' translation, scale, alpha and clip. Meanwhile the hero
 * and the view it goes into are hidden through their transition alpha, which the mounter never writes: a style or
 * bound value it applies during the flight would otherwise show them again.
 */
@TargetApi(29)
final class HeroFlight {
    /** The page popped, and the one it uncovers. */
    final StackBox.ScreenBox page, lower;
    /** The pop is the stack's own: when the flight ends, the core hears the heroes are back, then the dismissal. */
    boolean returning;
    private final StackBox stack;
    private final Mounter mounter;
    /** The links as they were when the pop began: ones the core sends during it are for the next. */
    private final int[] links;
    private final List<Hero> heroes = new ArrayList<>();
    /** How far the page's pop already was as the flight started (a pop that turns its push back), else 0. */
    private final float from;
    /**
     * The page's opacity as the flight started: a pop that turns back the push of a fading page starts with it part
     * faded in, and the heroes, drawn over it, start as faded and come in as they go.
     */
    private final float fromAlpha;
    private float t;
    private boolean resolved, ended;

    private HeroFlight(StackBox stack, StackBox.ScreenBox page, StackBox.ScreenBox lower, float from) {
        this.stack = stack;
        this.mounter = stack.mounter;
        this.page = page;
        this.lower = lower;
        this.links = page.heroLinks;
        this.from = from;
        this.fromAlpha = from > 0 ? page.getAlpha() : 1;
    }

    /**
     * The flight of {@code page}'s heroes into {@code lower}, or null when none runs: the page has no hero with a
     * source (the core lists none, also under reduced motion), the stack is not drawn by the GPU, or render nodes are
     * not public (before Android 10), where the core moves the sources itself once the app takes the page out.
     * {@code from}: how far the page's pop already is; the heroes go from where they are over the rest of it.
     */
    static HeroFlight start(StackBox stack, StackBox.ScreenBox page, StackBox.ScreenBox lower, float from) {
        if (Build.VERSION.SDK_INT < 29 || page.heroLinks.length == 0 || !stack.isHardwareAccelerated()) return null;
        return new HeroFlight(stack, page, lower, from);
    }

    /** How many heroes fly (tests): 0 until the stack first draws the flight. */
    int flying() {
        return heroes.size();
    }

    /** Where hero {@code i} is drawn now, in the stack (tests). */
    RectF bounds(int i) {
        RenderNode frame = heroes.get(i).frame;
        float x = frame.getTranslationX(), y = frame.getTranslationY();
        return new RectF(x, y, x + frame.getWidth(), y + frame.getHeight());
    }

    /** Where hero {@code i} starts and ends (tests). */
    RectF from(int i) {
        return new RectF(heroes.get(i).from);
    }

    RectF to(int i) {
        return new RectF(heroes.get(i).to);
    }

    /** How opaque hero {@code i} is drawn now (tests). */
    float alpha(int i) {
        return heroes.get(i).frame.getAlpha();
    }

    /**
     * Records the heroes and hides the real views, once the pages are laid out for the frame that first shows the
     * flight: the page below was {@code GONE} until the pop began. A link flies only when both of its views show,
     * judged on the views as they are now (a row scrolled away, a hero scrolled off its page do not fly).
     */
    void resolve() {
        if (resolved || ended) return;
        resolved = true;
        RectF shown = new RectF();
        for (int i = 0; i + 4 < links.length; i += 5) {
            View hero = mounter.views.get(links[i]), source = mounter.views.get(links[i + 1]);
            if (hero == null || source == null || hero.getWidth() <= 0 || source.getWidth() <= 0) continue;
            Hero h = new Hero(hero, source, links[i + 2] != 0, links[i + 3], links[i + 4]);
            if (!locate(hero, page, h.from, shown) || !locate(source, lower, h.to, shown)) continue;
            h.fromRadius = radius(hero, h.from);
            h.toRadius = radius(source, h.to);
            h.record();
            heroes.add(h);
        }
        for (Hero h : heroes) {
            h.hero.setTransitionAlpha(0);
            h.source.setTransitionAlpha(0);
        }
        // Drawn now, in this frame: no other frame needs asking for.
        for (Hero h : heroes) h.place(t, lerp(fromAlpha, 1, t));
    }

    /**
     * Moves the heroes with the page's pop {@code t} of the way (0: on the page, 1: in their sources): from where
     * they were as it started, at {@code from}.
     */
    void progress(float t) {
        this.t = from <= 0 ? t : from >= 1 ? 1 : Math.max(0, (t - from) / (1 - from));
        // Resolved with nothing that shows on both pages: nothing flies, nothing to draw again.
        if (ended || (resolved && heroes.isEmpty())) return;
        // The stack draws the flight (and records it, the first time): it re-records only its own short list.
        stack.invalidate();
        if (!resolved) return;
        for (Hero h : heroes) h.place(this.t, lerp(fromAlpha, 1, this.t));
    }

    /**
     * Heroes among {@code views} hold another view now (deleted, a still took their view's place): the flight draws
     * them as they are. What a hero holds is recorded as nodes of their own, updated with the window; a hero's own
     * drawing, recorded once, still holds the view that went.
     */
    void redraw(View[] views) {
        if (!resolved || ended) return;
        for (Hero h : heroes) {
            for (View v : views) {
                if (h.hero == v) h.redrawHero();
            }
        }
    }

    /** Draws the heroes over the pages, the first link lowest. */
    void draw(Canvas canvas) {
        if (ended || !canvas.isHardwareAccelerated()) return;
        for (Hero h : heroes) canvas.drawRenderNode(h.frame);
    }

    /**
     * Shows the real views again and lets the nodes go. {@code dropMotion}: the app took the page out during the
     * flight, before the core heard the heroes were back, so it moved the sources from the heroes' frames meanwhile;
     * those moves end at once, under the flight that already showed them.
     */
    void end(boolean dropMotion) {
        if (ended) return;
        ended = true;
        for (Hero h : heroes) {
            if (dropMotion) {
                mounter.finishMotion(h.source);
                mounter.finishMotion(h.hero);
            }
            h.hero.setTransitionAlpha(1);
            h.source.setTransitionAlpha(1);
            h.discard();
        }
        heroes.clear();
        stack.invalidate();
    }

    /**
     * {@code view}'s bounds in the stack with its page in place, into {@code bounds}, and whether any of it shows:
     * it and its ancestors up to the page are visible and some of it lies inside the clips of the ancestors that
     * clip and inside the stack.
     */
    private boolean locate(View view, View page, RectF bounds, RectF shown) {
        if (!view.isAttachedToWindow()) return false;
        bounds.set(0, 0, view.getWidth(), view.getHeight());
        shown.set(bounds);
        View v = view;
        while (v != page) {
            if (v.getVisibility() != View.VISIBLE) return false;
            ViewParent p = v.getParent();
            if (!(p instanceof View)) return false;
            View parent = (View) p;
            // A box with `overflow: hidden` clips what it holds; a group clipping its children clips each to its bounds.
            if ((v != view && v instanceof Box && ((Box) v).clip)
                    || (parent instanceof ViewGroup && ((ViewGroup) parent).getClipChildren())) {
                if (!shown.intersect(0, 0, v.getWidth(), v.getHeight())) return false;
            }
            Matrix m = Skew.matrix(v);
            if (!m.isIdentity()) {
                m.mapRect(bounds);
                m.mapRect(shown);
            }
            float dx = v.getLeft() - parent.getScrollX(), dy = v.getTop() - parent.getScrollY();
            bounds.offset(dx, dy);
            shown.offset(dx, dy);
            v = parent;
        }
        if (page.getVisibility() != View.VISIBLE || page.getParent() != stack) return false;
        bounds.offset(page.getLeft(), page.getTop());
        shown.offset(page.getLeft(), page.getTop());
        return shown.intersect(0, 0, stack.getWidth(), stack.getHeight());
    }

    /**
     * The corner radius {@code view} shows at its bounds (px): the mean of its corners, fitted to its size. The flight
     * clips to one radius (a round rect outline); corners that differ round to their mean while it moves.
     */
    private static float radius(View view, RectF bounds) {
        Decor decor = decor(view);
        if (decor == null) return 0;
        float r = (decor.radii[0] + decor.radii[1] + decor.radii[2] + decor.radii[3]) / 4;
        // The view's own scale: its bounds here include it, its radii do not.
        float scale = view.getWidth() > 0 ? bounds.width() / view.getWidth() : 1;
        return Math.min(r * scale, Math.min(bounds.width(), bounds.height()) / 2);
    }

    /** The look NSH draws for {@code view} (its background, corners, borders), or null for a view of another kind. */
    private static Decor decor(View view) {
        return view instanceof Box ? ((Box) view).decor
                : view instanceof ImageBox ? ((ImageBox) view).decor
                : view instanceof TextBox ? ((TextBox) view).decor
                : view instanceof ScrollBox ? ((ScrollBox) view).decor
                : view instanceof InputBox ? ((InputBox) view).decor
                : null;
    }

    private static float lerp(float a, float b, float t) {
        return a + (b - a) * t;
    }

    /** One hero and the view it goes into. */
    private static final class Hero {
        final View hero, source;
        /** The source is keyed `sharedBounds`: the hero's content fades out as the source's fades in. */
        final boolean bounds;
        /** `sharedResize` of the hero's and the source's content: 0 layout, 1 clip, 2 scale. */
        final int heroResize, sourceResize;
        final RectF from = new RectF(), to = new RectF();
        float fromRadius, toRadius;
        /** The moving bounds, clipping the content; inside it the hero's content, and the source's for bounds. */
        RenderNode frame, heroContent, sourceContent;
        /**
         * Each view's background color filling the moving bounds under its content (null: none). As in the core's
         * moves, a view's own paint follows the bounds and only what it holds is clipped or scaled: scaled content
         * that no longer fills the bounds shows the view's background around it, not a gap.
         */
        RenderNode heroFill, sourceFill;
        private final Outline outline = new Outline();
        private float heroAlpha, sourceAlpha;
        /** The size (px) each view's content was recorded at. */
        private int heroWidth, heroHeight, sourceWidth, sourceHeight;

        Hero(View hero, View source, boolean bounds, int heroResize, int sourceResize) {
            this.hero = hero;
            this.source = source;
            this.bounds = bounds;
            this.heroResize = heroResize;
            this.sourceResize = sourceResize;
        }

        /** Records the views' drawing once; their children's nodes are drawn from theirs. */
        void record() {
            heroAlpha = hero.getAlpha();
            heroWidth = hero.getWidth();
            heroHeight = hero.getHeight();
            heroContent = content(hero, "hero");
            heroFill = fill(hero);
            if (bounds) {
                sourceAlpha = source.getAlpha();
                sourceWidth = source.getWidth();
                sourceHeight = source.getHeight();
                sourceContent = content(source, "hero source");
                sourceFill = fill(source);
            }
            frame = new RenderNode("hero flight");
            frame.setClipToBounds(true);
            RecordingCanvas c = frame.beginRecording();
            try {
                if (heroFill != null) c.drawRenderNode(heroFill);
                c.drawRenderNode(heroContent);
                if (sourceFill != null) c.drawRenderNode(sourceFill);
                if (sourceContent != null) c.drawRenderNode(sourceContent);
            } finally {
                frame.endRecording();
            }
        }

        /** {@code view}'s background color as a node that fills whatever bounds it is given, or null for none. */
        private static RenderNode fill(View view) {
            Decor decor = decor(view);
            if (decor == null || android.graphics.Color.alpha(decor.fill) == 0) return null;
            RenderNode node = new RenderNode("hero fill");
            // A color fills the node's bounds as they are when drawn: recorded once, resized by setPosition.
            RecordingCanvas c = node.beginRecording();
            try {
                c.drawColor(decor.fill);
            } finally {
                node.endRecording();
            }
            return node;
        }

        /** Records the hero's drawing again, as it is now. */
        void redrawHero() {
            record(heroContent, hero);
        }

        void discard() {
            frame.discardDisplayList();
            heroContent.discardDisplayList();
            if (sourceContent != null) sourceContent.discardDisplayList();
            if (heroFill != null) heroFill.discardDisplayList();
            if (sourceFill != null) sourceFill.discardDisplayList();
        }

        private static RenderNode content(View view, String name) {
            RenderNode node = new RenderNode(name);
            record(node, view);
            return node;
        }

        /** Records what {@code view} draws into {@code node}. */
        private static void record(RenderNode node, View view) {
            int w = view.getWidth(), h = view.getHeight();
            node.setPosition(0, 0, w, h);
            node.setPivotX(0);
            node.setPivotY(0);
            RecordingCanvas c = node.beginRecording(w, h);
            try {
                // As the view records its own node: what it draws, its background and its children, assumes its
                // scroll offset is already applied.
                c.translate(-view.getScrollX(), -view.getScrollY());
                view.draw(c);
            } finally {
                node.endRecording();
            }
        }

        /**
         * The bounds {@code t} of the way from the hero's to the source's, with the content in them as
         * `sharedResize` says: clip keeps it at its size from the top left; scale fits its width, centred
         * vertically. Layout (the content laid out again at each size) cannot be had from a recording: it scales.
         * {@code alpha}: how opaque the whole hero is drawn.
         */
        void place(float t, float alpha) {
            frame.setAlpha(alpha);
            float x = lerp(from.left, to.left, t), y = lerp(from.top, to.top, t);
            float w = lerp(from.width(), to.width(), t), h = lerp(from.height(), to.height(), t);
            int width = Math.max(1, Math.round(w)), height = Math.max(1, Math.round(h));
            frame.setPosition(0, 0, width, height);
            frame.setTranslationX(x);
            frame.setTranslationY(y);
            float radius = lerp(fromRadius, toRadius, t);
            if (radius > 0) {
                outline.setRoundRect(0, 0, width, height, radius);
                frame.setOutline(outline);
                frame.setClipToOutline(true);
            } else {
                frame.setClipToOutline(false);
            }
            fit(heroContent, heroWidth, heroHeight, heroResize, width, height);
            float heroShows = sourceContent != null ? heroAlpha * (1 - t) : heroAlpha;
            heroContent.setAlpha(heroShows);
            if (heroFill != null) {
                heroFill.setPosition(0, 0, width, height);
                heroFill.setAlpha(heroShows);
            }
            if (sourceContent != null) {
                fit(sourceContent, sourceWidth, sourceHeight, sourceResize, width, height);
                sourceContent.setAlpha(sourceAlpha * t);
                if (sourceFill != null) {
                    sourceFill.setPosition(0, 0, width, height);
                    sourceFill.setAlpha(sourceAlpha * t);
                }
            }
        }

        private static void fit(RenderNode content, int contentWidth, int contentHeight, int resize, int width,
                                int height) {
            if (resize == 1) {
                content.setScaleX(1);
                content.setScaleY(1);
                content.setTranslationY(0);
                return;
            }
            float k = width / (float) Math.max(1, contentWidth);
            content.setScaleX(k);
            content.setScaleY(k);
            content.setTranslationY((height - contentHeight * k) / 2);
        }
    }
}
