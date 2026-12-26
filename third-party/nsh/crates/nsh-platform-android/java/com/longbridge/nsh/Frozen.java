package com.longbridge.nsh;

import android.annotation.SuppressLint;
import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Matrix;
import android.graphics.Paint;
import android.graphics.Rect;
import android.graphics.RectF;
import android.view.Choreographer;
import android.view.Display;
import android.view.SurfaceView;
import android.view.TextureView;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewParent;
import android.webkit.WebView;
import java.util.ArrayList;
import java.util.List;

/**
 * A still of a view deleted while its page still shows leaving ({@link Mounter#delete}): taken as the mount batch
 * deleting the view ends, it shows in its place until the page is gone, so the live view (a web view, a native
 * component) can stop at once instead of playing on, heard, under the leaving page.
 *
 * <p>Stills are drawn on the main thread, their page's transition running, so what one frame draws is bounded: only
 * the part of a view the window shows is drawn, and the stills of a frame share a budget ({@link Budget}), smaller on a
 * faster display, the views that show most served first. A view drawn smaller than it shows is stretched back over
 * its place; the page is moving and fading out meanwhile.
 */
@SuppressLint("ViewConstructor")
final class Frozen extends View {
    /** The smallest scale a still is drawn at: a view the budget leaves less for has none. */
    private static final double MIN_SCALE = 0.25;
    /** The stills of one frame that hold a web view, whose software drawing takes a while however small. */
    private static final int MAX_WEB = 1;
    /** The texture views the stills of one frame read back, each a wait for the GPU however small. */
    private static final int MAX_READ_BACKS = 2;
    /** The display's refresh rate (Hz) tests set; 0 reads the display's. */
    static float refreshRate;

    private Bitmap still;
    /** The part of the view the still shows, in the view's bounds as it was taken, and those bounds' size. */
    private final Rect area;
    private final int viewWidth, viewHeight;
    private final RectF bounds = new RectF();
    /** A still smaller than the view is stretched to it: filtered, not blocky. */
    private final Paint paint = new Paint(Paint.FILTER_BITMAP_FLAG);

    private Frozen(Context context, Bitmap still, Rect area, int viewWidth, int viewHeight) {
        super(context);
        this.still = still;
        this.area = area;
        this.viewWidth = viewWidth;
        this.viewHeight = viewHeight;
    }

    /**
     * What the stills drawn in one frame may still take ({@link Mounter#stills}): pixels, each still counting at
     * least {@link #floor} and the texture frames it reads back on top, how many hold a web view, and how many texture
     * views they read back.
     */
    static final class Budget {
        long pixels;
        int web, readBacks;
        final long floor;

        Budget(View view) {
            pixels = budget(view);
            floor = floor(view);
        }
    }

    /**
     * Stills of what each of {@code views} shows now (null entries have none), to lay out over their bounds, drawn
     * within what the frame's budget has left: the views that show most first, so a page-sized view deleted after
     * small ones still has its still. A view has none (null) when no part of it shows (hidden, fully transparent, out
     * of the window, clipped away by what holds it), the budget has too little left for it, the frame already drew its
     * web view or has fewer read-backs left than the texture views it shows, it holds a surface the app's window does
     * not draw ({@link SurfaceView}), its software drawing fails (a hardware bitmap in it), or the memory for it is
     * short.
     */
    static Frozen[] of(View[] views, Mounter mounter) {
        Frozen[] stills = new Frozen[views.length];
        List<Candidate> shown = new ArrayList<>();
        for (int i = 0; i < views.length; i++) {
            View view = views[i];
            // A view draws itself even when hidden: what its parents would not draw has no still.
            if (view == null || view.getWidth() <= 0 || view.getHeight() <= 0 || !view.isShown()
                    || transparent(view)) {
                continue;
            }
            Rect area = new Rect();
            if (shown(view, area)) shown.add(new Candidate(i, view, area));
        }
        if (shown.isEmpty()) return stills;
        // Stable: views that show as much keep the order they were deleted in.
        shown.sort((a, b) -> Long.compare(b.pixels, a.pixels));
        Budget budget = mounter.stills(shown.get(0).view);
        List<TextureView> textures = new ArrayList<>();
        for (Candidate c : shown) {
            // What the smallest still it may have would take, before its subtree is walked.
            if (budget.pixels < Math.max(budget.floor, (long) (c.pixels * MIN_SCALE * MIN_SCALE))) continue;
            if (c.view instanceof WebView && budget.web >= MAX_WEB) continue;
            textures.clear();
            boolean[] web = {c.view instanceof WebView};
            if (!drawable(c.view, textures, web)) continue;
            if (web[0] && budget.web >= MAX_WEB) continue;
            stills[c.index] = draw(c.view, c.area, textures, web[0], budget);
        }
        return stills;
    }

    /** A view some of which shows, the part that does and its pixels. */
    private static final class Candidate {
        final int index;
        final View view;
        final Rect area;
        final long pixels;

        Candidate(int index, View view, Rect area) {
            this.index = index;
            this.view = view;
            this.area = area;
            pixels = (long) area.width() * area.height();
        }
    }

    /**
     * A still of {@code area} of {@code view}, at the largest scale up to 1 whose pixels, at least the budget's floor,
     * and the texture frames it reads back fit in what the budget has left; null when that scale is below
     * {@link #MIN_SCALE} or the drawing fails.
     */
    private static Frozen draw(View view, Rect area, List<TextureView> textures, boolean web, Budget budget) {
        int w = view.getWidth(), h = view.getHeight();
        // Where each texture view lies in the view, and those the area shows.
        List<Matrix> places = new ArrayList<>();
        List<TextureView> read = new ArrayList<>();
        RectF placed = new RectF();
        long areaPixels = (long) area.width() * area.height();
        // A frame is read back at the still's scale and at most as many pixels as the still holds.
        long frames = 0;
        for (TextureView t : textures) {
            int tw = t.getWidth(), th = t.getHeight();
            if (tw <= 0 || th <= 0) continue;
            Matrix m = new Matrix();
            for (View v = t; v != view; v = (View) v.getParent()) {
                m.postConcat(Skew.matrix(v));
                View parent = (View) v.getParent();
                m.postTranslate(v.getLeft() - parent.getScrollX(), v.getTop() - parent.getScrollY());
            }
            placed.set(0, 0, tw, th);
            m.mapRect(placed);
            if (!placed.intersects(area.left, area.top, area.right, area.bottom)) continue;
            // All of them or none: a still missing some would show their places empty.
            if (budget.readBacks + read.size() >= MAX_READ_BACKS) return null;
            read.add(t);
            places.add(m);
            frames += Math.min(areaPixels, (long) tw * th);
        }
        // The pixels at scale s are s² times these; the still counts at least the floor.
        double all = areaPixels + frames, left = budget.pixels;
        double squared = areaPixels * left / all >= budget.floor ? left / all
                : (left - budget.floor) / Math.max(1, frames);
        double scale = Math.min(1, Math.sqrt(squared));
        if (scale < MIN_SCALE) return null;
        // Rounded down, so the frame's stills never hold more than its budget.
        int stillWidth = (int) (area.width() * scale), stillHeight = (int) (area.height() * scale);
        if (stillWidth <= 0 || stillHeight <= 0) return null;
        Bitmap still;
        try {
            still = Bitmap.createBitmap(stillWidth, stillHeight, Bitmap.Config.ARGB_8888);
        } catch (OutOfMemoryError | IllegalArgumentException e) {
            return null;
        }
        // Spent whether the drawing then succeeds or not: the budget bounds the time drawing takes.
        long pixels = (long) stillWidth * stillHeight;
        float sx = stillWidth / (float) area.width(), sy = stillHeight / (float) area.height();
        int[] sizes = new int[read.size() * 2];
        long spent = Math.max(budget.floor, pixels);
        for (int i = 0; i < read.size(); i++) {
            TextureView t = read.get(i);
            int tw = t.getWidth(), th = t.getHeight();
            double fit = Math.min(1, Math.sqrt(pixels / ((double) tw * sx * th * sy)));
            sizes[i * 2] = Math.max(1, (int) (tw * sx * fit));
            sizes[i * 2 + 1] = Math.max(1, (int) (th * sy * fit));
            spent += (long) sizes[i * 2] * sizes[i * 2 + 1];
        }
        budget.pixels -= spent;
        if (web) budget.web++;
        budget.readBacks += read.size();
        try {
            Canvas c = new Canvas(still);
            c.scale(sx, sy);
            c.translate(-area.left, -area.top);
            int at = c.save();
            // As the view draws into its own node: what it draws assumes its scroll offset is already applied.
            c.translate(-view.getScrollX(), -view.getScrollY());
            view.draw(c);
            c.restoreToCount(at);
            // A texture view draws only on the GPU: its whole last frame is read back, scaled down, and goes over
            // the drawing where it shows.
            for (int i = 0; i < read.size(); i++) {
                TextureView t = read.get(i);
                Bitmap frame = t.getBitmap(sizes[i * 2], sizes[i * 2 + 1]);
                if (frame == null) continue;
                c.save();
                c.concat(places.get(i));
                c.drawBitmap(frame, null, new Rect(0, 0, t.getWidth(), t.getHeight()), null);
                c.restore();
                frame.recycle();
            }
        } catch (RuntimeException | OutOfMemoryError e) {
            still.recycle();
            return null;
        }
        Frozen frozen = new Frozen(view.getContext(), still, area, w, h);
        // Its parent applies its transparency: the still shows as it did.
        frozen.setAlpha(view.getAlpha());
        return frozen;
    }

    /**
     * The pixels the stills of one frame hold together: a quarter of the screen's at 60 Hz, less on a faster display,
     * whose frames are shorter.
     */
    static long budget(View view) {
        android.util.DisplayMetrics screen = view.getResources().getDisplayMetrics();
        float rate = refreshRate;
        if (rate <= 0) {
            Display display = view.getDisplay();
            rate = display != null ? display.getRefreshRate() : 60;
        }
        // A 60 Hz display reports a little over 60 (60.000004 on an emulator): rates count in whole hertz.
        double share = Math.min(1, 60.0 / Math.max(1, Math.round(rate)));
        return Math.max(1, (long) ((double) screen.widthPixels * screen.heightPixels / 4 * share));
    }

    /**
     * The least one still takes of the budget, however small: a thirty-second of the screen's pixels, for what drawing
     * any view costs beyond its pixels.
     */
    static long floor(View view) {
        android.util.DisplayMetrics screen = view.getResources().getDisplayMetrics();
        return Math.max(1, (long) screen.widthPixels * screen.heightPixels / 32);
    }

    /**
     * Whether {@code view}, or what holds it in its page, is fully transparent: it draws, but shows nothing. The page
     * itself and what holds it are left out: their opacity is the transition's, the page leaving. So is a transition
     * alpha: a flight hides its heroes through it while they show in it.
     */
    private static boolean transparent(View view) {
        for (View v = view; v != null && !(v instanceof StackBox.ScreenBox); ) {
            if (v.getAlpha() == 0) return true;
            ViewParent p = v.getParent();
            v = p instanceof View ? (View) p : null;
        }
        return false;
    }

    /**
     * The part of {@code view}'s bounds the window shows, into {@code area} (rounded out to whole pixels), and
     * whether there is any: inside the window and the clips of what holds it (a box with `overflow: hidden`, a group
     * clipping its children, a clip outline or clip bounds), through their transforms and scrolling.
     */
    private static boolean shown(View view, Rect area) {
        RectF r = new RectF(0, 0, view.getWidth(), view.getHeight());
        // From the view's coordinates to those of the ancestor `r` is in.
        Matrix up = new Matrix();
        View v = view;
        while (true) {
            ViewParent p = v.getParent();
            // The window clips its root; a group clipping its children clips each to its bounds.
            boolean clips = !(p instanceof View) || v.getClipToOutline()
                    || (v != view && v instanceof Box && ((Box) v).clip)
                    || (p instanceof ViewGroup && ((ViewGroup) p).getClipChildren());
            if (clips && !r.intersect(0, 0, v.getWidth(), v.getHeight())) return false;
            Rect clip = v.getClipBounds();
            if (clip != null && !r.intersect(clip.left, clip.top, clip.right, clip.bottom)) return false;
            if (!(p instanceof View)) break;
            View parent = (View) p;
            Matrix m = Skew.matrix(v);
            if (!m.isIdentity()) {
                up.postConcat(m);
                m.mapRect(r);
            }
            float dx = v.getLeft() - parent.getScrollX(), dy = v.getTop() - parent.getScrollY();
            up.postTranslate(dx, dy);
            r.offset(dx, dy);
            v = parent;
        }
        Matrix down = new Matrix();
        if (!up.invert(down)) return false;
        down.mapRect(r);
        if (!r.intersect(0, 0, view.getWidth(), view.getHeight())) return false;
        area.set((int) Math.floor(r.left), (int) Math.floor(r.top), (int) Math.ceil(r.right),
                (int) Math.ceil(r.bottom));
        return !area.isEmpty();
    }

    /**
     * Whether a software canvas draws what {@code view} shows, but for the texture views it collects into
     * {@code textures}: a visible {@link SurfaceView} in it shows a surface no canvas holds. {@code web[0]} is set
     * when it shows a web view.
     */
    private static boolean drawable(View view, List<TextureView> textures, boolean[] web) {
        if (view.getVisibility() != VISIBLE) return true;
        if (view instanceof SurfaceView) return false;
        if (view instanceof TextureView) {
            textures.add((TextureView) view);
            return true;
        }
        if (view instanceof WebView) {
            web[0] = true;
            return true;
        }
        if (view instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) view;
            for (int i = 0; i < group.getChildCount(); i++) {
                if (!drawable(group.getChildAt(i), textures, web)) return false;
            }
        }
        return true;
    }

    /** The still's pixels (tests). */
    Bitmap still() {
        return still;
    }

    /** The part of the view the still shows, in the view's bounds (tests). */
    Rect area() {
        return new Rect(area);
    }

    @Override
    protected void onDraw(Canvas canvas) {
        Bitmap b = still;
        if (b == null) return;
        // Laid out over the view's bounds: its part goes where it showed.
        float kx = getWidth() / (float) viewWidth, ky = getHeight() / (float) viewHeight;
        bounds.set(area.left * kx, area.top * ky, area.right * kx, area.bottom * ky);
        canvas.drawBitmap(b, null, bounds, paint);
    }

    /**
     * Lets the still go, its view taken down: its pixels are freed once a frame without it was drawn. The next
     * frame's traversal takes it out of what the window draws; until then the frame already sent may draw it.
     */
    void release() {
        Bitmap b = still;
        if (b == null) return;
        still = null;
        Choreographer.getInstance().postFrameCallback(
                first -> Choreographer.getInstance().postFrameCallback(second -> b.recycle()));
    }
}
