package com.longbridge.nsh;

import android.annotation.SuppressLint;
import android.content.Context;
import android.graphics.Canvas;
import android.text.Layout;
import android.text.SpannableString;
import android.text.Spanned;
import android.text.style.ClickableSpan;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewParent;
import android.view.accessibility.AccessibilityEvent;
import android.view.accessibility.AccessibilityManager;
import android.view.accessibility.AccessibilityNodeInfo;
import java.util.ArrayList;

/**
 * Draws a StaticLayout made on the engine thread: no text layout here. A
 * group: the views of its attachments (views and images inside the text)
 * are its children, placed on their placeholders by the core.
 */
@SuppressLint("ViewConstructor")
final class TextBox extends android.view.ViewGroup implements Node {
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

    /**
     * `pointerEvents` (`Box`'s codes): none lets touches through to the views below, box-none to them and its
     * inline views only, box-only keeps them from its inline views (#6144).
     */
    int pointerEvents;

    @Override
    public boolean dispatchTouchEvent(android.view.MotionEvent e) {
        if (pointerEvents == 1) return false;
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
     * applies per draw op and the shadow fades with the content.
     *
     * <p>A text that draws only its glyphs (no decor, span backgrounds,
     * underlines, text shadow, inline views, selection or highlighted area)
     * has nothing for them to overlap either: as a TextView without spans
     * or background, it reports none, and its alpha applies to the glyphs
     * without an offscreen layer on every frame it draws. */
    @Override
    public boolean hasOverlappingRendering() {
        if (decor.hasOuterShadows()) return false;
        return overlaps
                || decor.hasAnyDecoration()
                || getChildCount() > 0
                || areaStart >= 0
                || focusedLink != 0
                || colored
                || transitioning
                || getForeground() != null
                || (getBackground() != null && getBackground() != decor);
    }

    /**
     * Whether the text draws more than its glyphs where they could overlap ({@link #hasOverlappingRendering}): span
     * backgrounds, underlines or strikethroughs, attachments, or a text shadow (not known before API 29: assumed).
     */
    private boolean overlaps = true;

    private boolean overlaps(Layout layout) {
        if (decorated || android.os.Build.VERSION.SDK_INT < 29 || layout.getPaint().getShadowLayerRadius() > 0) {
            return true;
        }
        CharSequence text = layout.getText();
        if (!(text instanceof android.text.Spanned)) return false;
        android.text.Spanned spanned = (android.text.Spanned) text;
        int length = text.length();
        return spanned.getSpans(0, length, TextLayouts.Background.class).length > 0
                || spanned.getSpans(0, length, android.text.style.ReplacementSpan.class).length > 0;
    }

    final int id;
    boolean clip;
    /** Accessibility from the app's properties, if any. */
    A11y a11y;
    private Layout layout;
    private float contentX, contentY, contentWidth, contentHeight;
    /** How far down the text draws: the content box, or the last line a line limit shows if that is higher. */
    private float shownHeight;
    /**
     * Whether lines are cut (a line limit, or lines past the box): only then
     * is the text clipped. Otherwise glyphs draw past their line boxes, as in
     * CSS, where a line height under the font's (`lineHeight` equal to
     * `fontSize`) leaves descenders and accents outside the box.
     */
    private boolean cut;
    /** Whether it has underlines or strikethroughs ({@link TextLayouts.Decoration}). */
    private boolean decorated;

    /** Press handling, once the view has press listeners. */
    Pressable press;

    private final Mounter mounter;

    TextBox(Context context, Mounter mounter, int id) {
        super(context);
        this.id = id;
        this.mounter = mounter;
        setWillNotDraw(false);
        setClipChildren(false);
        decor.decorate(this);
        setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_YES);
    }

    @Override
    protected boolean verifyDrawable(android.graphics.drawable.Drawable who) {
        return who == decor || super.verifyDrawable(who);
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

    /** Attachments are placed by the core (`Box.place`). */
    @Override
    protected void onLayout(boolean changed, int l, int t, int r, int b) {}

    @Override
    public boolean shouldDelayChildPressedState() {
        return false;
    }

    @Override
    protected void onSizeChanged(int w, int h, int oldw, int oldh) {
        super.onSizeChanged(w, h, oldw, oldh);
        decor.applyPivot(this);
    }

    // Selection: the selectable view the text is in selects ({@link SelectableView}), and a `selectable` text outside
    // of one is an area of its own. Text that is not selectable pays nothing: no state, no listener, one check in
    // onDraw.

    /** `selectable`. */
    private boolean selectable;
    /** The area it is by itself, once touched. */
    private SelectableView own;
    /** `selectable={false}`: out of selectable views too. */
    boolean excluded;
    /** It continues the text before it (`ViewProps.continues_text`: a wrapped line's later part). */
    boolean continuesText;
    /** Horizontal auto margins in dp expanding the text's selection hit box (`ViewProps.selection_margins`). */
    float selectionMarginLeft;
    float selectionMarginRight;
    /** The line of its selectable view's document it shows ({@code ViewProps::document_line}), -1 none. */
    int documentLine = -1;
    /** The selectable view whose gesture this touch is ({@link SelectableView}), if any. */
    private SelectableView areaGesture;
    /** What a selectable view has selected here (UTF-16 offsets), or -1. */
    private int areaStart = -1, areaEnd = -1;
    /** `selectionColor`: the highlight and the handles' tint; null: the theme's. */
    private Integer selectionColor;
    private android.graphics.Paint highlightPaint;
    // Made at first use, like the paints and paths below: most texts are
    // never selected or decorated, and a page mounts hundreds of them.
    private android.graphics.Path selectionPath;

    private android.graphics.Path selectionPath() {
        if (selectionPath == null) selectionPath = new android.graphics.Path();
        return selectionPath;
    }

    void setSelectable(boolean selectable, boolean excluded, Integer selectionColor) {
        if (!selectable && own != null) own.clear();
        boolean recolor = !java.util.Objects.equals(this.selectionColor, selectionColor);
        this.selectable = selectable;
        this.excluded = excluded;
        this.selectionColor = selectionColor;
        if (recolor) {
            highlightPaint = null;
            if (areaStart >= 0) invalidate();
        }
    }

    /** Where its characters are: {@link TextLayouts#geometry} of its layout. */
    Layout geometry() {
        return TextLayouts.geometry(layout);
    }

    /** The layout {@link #layout} is drawn with ({@link TextLayouts#drawLayout}), and the one that is for. */
    private Layout drawn, drawnFor;

    private Layout drawn() {
        if (drawnFor != layout) {
            drawnFor = layout;
            drawn = TextLayouts.drawLayout(layout);
        }
        return drawn;
    }

    Layout layout() {
        return layout;
    }

    float contentX() {
        return contentX;
    }

    float contentY() {
        return contentY;
    }

    float contentWidth() {
        return contentWidth;
    }

    float contentHeight() {
        return contentHeight;
    }

    Integer selectionColor() {
        return selectionColor;
    }

    /** What a selectable view selected here: [{@code start}, {@code end}), or -1, -1. */
    void setAreaSelection(int start, int end) {
        if (start == areaStart && end == areaEnd) return;
        areaStart = start;
        areaEnd = end;
        invalidate();
    }

    /**
     * The taps of selectable text that does not listen to them itself: as on
     * the Web and iOS, a tap goes on to the nearest box outwards that listens
     * to taps (a pressable row, a terminal), and a long press that selects
     * cancels that box's press.
     */
    private final Box.LongOnly taps = new Box.LongOnly(this);

    private void forwardTaps(android.view.MotionEvent e, boolean selecting) {
        if (selecting) taps.longPressed();
        else taps.forward(e, press != null && mounter.handlesTap(id), mounter);
    }

    /** Hands the touch to the press listeners, or cancels their press once a selection took over. */
    private void forwardPress(android.view.MotionEvent e, boolean selecting) {
        if (press == null) return;
        if (selecting) {
            // The long press selected: the press is over.
            android.view.MotionEvent cancel = android.view.MotionEvent.obtain(e);
            cancel.setAction(android.view.MotionEvent.ACTION_CANCEL);
            press.onTouchEvent(cancel);
            cancel.recycle();
        } else {
            press.onTouchEvent(e);
        }
    }

    /** Hovers follow pointerEvents as touches do: none passes them to the views below (`Box`'s hover routing). */
    @Override
    protected boolean dispatchHoverEvent(android.view.MotionEvent e) {
        return pointerEvents != 1 && super.dispatchHoverEvent(e);
    }

    @Override
    public boolean onInterceptTouchEvent(android.view.MotionEvent e) {
        return pointerEvents == 3 || super.onInterceptTouchEvent(e);
    }

    @android.annotation.SuppressLint("ClickableViewAccessibility")
    @Override
    public boolean onTouchEvent(android.view.MotionEvent e) {
        // box-none: only its inline views take touches, never the text.
        if (pointerEvents == 2) return false;
        // In a selectable view, the area selects (across its texts); a text outside of one, by itself.
        if (e.getActionMasked() == android.view.MotionEvent.ACTION_DOWN) {
            areaGesture = excluded ? null : mounter.selectableViewOf(this);
            if (areaGesture == null && selectable) {
                if (own == null) own = new SelectableView(mounter, this, id);
                areaGesture = own;
            }
        }
        if (areaGesture != null) {
            forwardPress(e, areaGesture.selecting());
            forwardTaps(e, areaGesture.selecting());
            return areaGesture.onTextTouch(this, e);
        }
        return press != null && press.onTouchEvent(e);
    }

    @Override
    protected void onDetachedFromWindow() {
        if (own != null) own.clear();
        if (mounter.selectedArea != null) mounter.selectedArea.textChanged(this);
        super.onDetachedFromWindow();
    }

    /**
     * The UTF-16 range {@code start..end} as a copy gives it, as
     * {@code AttributedText::copied_text} in nsh-core: attachments as their
     * copy texts (none without one), hidden runs left out.
     */
    String copied(int start, int end) {
        if (layout == null) return "";
        return TextLayouts.copied(layout.getText(), start, end, copyAt, copyTexts);
    }

    @Override
    public boolean performClick() {
        super.performClick();
        if (keyClick && focusedLink != 0) {
            for (int kind : new int[] {Native.PRESS_IN, Native.PRESS_OUT, Native.PRESS}) {
                if (linkWants(focusedLink, kind)) mounter.event(focusedLink, kind);
            }
            return true;
        }
        int link = mounter.wants(id, Native.PRESS) ? -1 : onlyLink();
        if (link >= 0) pressLink(link);
        else if (press != null) press.click();
        return true;
    }

    /** Screen readers read the text (unless a label replaces it). */
    @Override
    public void onInitializeAccessibilityNodeInfo(AccessibilityNodeInfo info) {
        super.onInitializeAccessibilityNodeInfo(info);
        if (layout != null && getContentDescription() == null) {
            info.setText(spoken());
        }
        // Several links are opened from the text's spans, not by a click on the whole of it, unless the app takes one.
        if (isClickable() && hasLinks() && !mounter.wants(id, Native.PRESS) && onlyLink() < 0
                && (a11y == null || !a11y.has("activate"))) {
            info.setClickable(false);
            info.removeAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_CLICK);
        }
        if (info.getClassName() == null || info.getClassName().equals(View.class.getName())) {
            info.setClassName("android.widget.TextView");
        }
    }

    /**
     * The text as a screen reader takes it: without its hidden runs, with the words of its inline views in their places
     * (they are elements of their own beside it), and with its links as {@link ClickableSpan}s, which
     * TalkBack goes through one by one (its Links reading control) and opens.
     */
    private CharSequence spoken() {
        CharSequence text = layout.getText();
        int[] at = inlineAt(text);
        String[] words = new String[at.length];
        for (int i = 0; i < at.length; i++) words[i] = words(getChildAt(i));
        String shown = TextLayouts.copied(text, 0, text.length(), at, words);
        if (!hasLinks()) return shown;
        SpannableString spoken = new SpannableString(shown);
        for (int i = 0; i < linkEvents.length; i++) {
            if (!pressable(i)) continue;
            int start = TextLayouts.copied(text, 0, links[i * 3], at, words).length();
            int end = TextLayouts.copied(text, 0, links[i * 3 + 1], at, words).length();
            if (start < end) spoken.setSpan(spokenLink(linkNode(i)), start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
        }
        return spoken;
    }

    /** Where the inline views are in {@code text}, in their order: none when they are not all there. */
    private int[] inlineAt(CharSequence text) {
        int views = getChildCount();
        if (views == 0 || !(text instanceof Spanned)) return TextLayouts.NO_COPIES;
        Spanned spanned = (Spanned) text;
        int[] at = new int[views];
        int found = 0;
        for (int i = 0; i < text.length(); i++) {
            if (text.charAt(i) != '\uFFFC') continue;
            TextLayouts.Attachment[] here = spanned.getSpans(i, i + 1, TextLayouts.Attachment.class);
            // One without a height is a span's padding.
            if (here.length == 0 || here[0].height <= 0) continue;
            if (found == views) return TextLayouts.NO_COPIES;
            at[found++] = i;
        }
        return found == views ? at : TextLayouts.NO_COPIES;
    }

    /** What a screen reader says of {@code v} and the views in it. */
    private static String words(View v) {
        int important = v.getImportantForAccessibility();
        if (v.getVisibility() != VISIBLE || important == IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS) return "";
        if (v.getContentDescription() != null) return v.getContentDescription().toString();
        if (v instanceof TextBox) return ((TextBox) v).layout == null ? "" : ((TextBox) v).spoken().toString();
        if (!(v instanceof ViewGroup)) return "";
        StringBuilder all = new StringBuilder();
        for (int i = 0; i < ((ViewGroup) v).getChildCount(); i++) {
            String words = words(((ViewGroup) v).getChildAt(i));
            if (words.isEmpty()) continue;
            if (all.length() > 0) all.append(' ');
            all.append(words);
        }
        return all.toString();
    }

    /** The {@link Link}s a screen reader got, for as long as the text has them. */
    private ArrayList<Link> spokenLinks;

    private Link spokenLink(int node) {
        if (spokenLinks == null) spokenLinks = new ArrayList<>();
        for (Link link : spokenLinks) if (link.node == node) return link;
        Link link = new Link(node);
        spokenLinks.add(link);
        return link;
    }

    /**
     * A link of the text for a screen reader. The system finds the one to open in a new node of the text by the id each
     * {@link ClickableSpan} object is made with, so a link keeps its object. It goes by its node, as the text may have
     * others by the time it is opened.
     */
    private final class Link extends ClickableSpan {
        private final int node;

        Link(int node) {
            this.node = node;
        }

        @Override
        public void onClick(View view) {
            for (int i = 0; i < linkEvents.length; i++) {
                if (linkNode(i) == node && pressable(i)) {
                    pressLink(i);
                    return;
                }
            }
        }
    }

    /** Whether link {@code link} listens to presses (one may only listen to long presses, or show a hint). */
    private boolean pressable(int link) {
        return (linkEvents[link] & (1L << Native.PRESS)) != 0;
    }

    private void pressLink(int link) {
        mounter.event(linkNode(link), Native.PRESS);
    }

    /** The text's link when it has one alone, which a click on the text opens; else -1. */
    private int onlyLink() {
        int only = -1;
        for (int i = 0; i < linkEvents.length; i++) {
            if (!pressable(i)) continue;
            if (only >= 0) return -1;
            only = i;
        }
        return only;
    }

    /** What attachments copy as: their offsets (ascending) and texts. */
    private int[] copyAt = TextLayouts.NO_COPIES;
    private String[] copyTexts = TextLayouts.NO_COPY_TEXTS;

    void setCopyTexts(int[] at, String[] texts) {
        copyAt = at;
        copyTexts = texts;
    }

    /** Pressable spans: (start, end, node) triples in UTF-16 offsets, and their events. */
    private int[] links = new int[0];
    private long[] linkEvents = new long[0];
    /** Which of them Tab stops at ({@code TextLink::focus_stop}). */
    private boolean[] linkStops = new boolean[0];
    /**
     * The link (its node) that has the keyboard focus while this text has Android's, 0 for the text itself: a link has
     * no view to take it ({@link Mounter#moveFocus}).
     */
    int focusedLink;

    void setLinks(int[] links, long[] events, boolean[] stops) {
        this.links = links;
        this.linkEvents = events;
        this.linkStops = stops;
        if (spokenLinks != null) spokenLinks.removeIf(link -> linkIndex(link.node) < 0);
    }

    /** The link with the focus is {@code link}: drawn highlighted, as Android's own texts draw a link with the focus. */
    void focusLink(int link) {
        if (focusedLink == link) return;
        focusedLink = link;
        invalidate();
    }

    private int linkIndex(int node) {
        for (int i = 0; i < linkEvents.length; i++) {
            if (linkNode(i) == node) return i;
        }
        return -1;
    }

    boolean linkWants(int node, int kind) {
        int i = linkIndex(node);
        return i >= 0 && (linkEvents[i] & (1L << kind)) != 0;
    }

    /** Whether Tab stops at the link: some of its characters show, which {@code numberOfLines} can cut away. */
    boolean linkStop(int node) {
        int i = linkIndex(node);
        return i >= 0 && linkStops[i] && linkShows(i);
    }

    /**
     * Whether some of link {@code i}'s characters show. Tab asks this of every link in the window, so where nothing
     * cuts the link's lines, the lines say so: its boxes take far longer.
     */
    private boolean linkShows(int i) {
        int start = links[i * 3], end = links[i * 3 + 1];
        if (layout == null || start >= end) return false;
        int last = layout.getLineForOffset(end - 1);
        boolean whole = layout.getLineBottom(last) <= shownHeight;
        for (int line = last; whole && line >= 0; line--) {
            whole = layout.getEllipsisCount(line) == 0;
            if (layout.getLineStart(line) <= start) break;
        }
        return whole || linkBounds(linkNode(i)) != null;
    }

    /** The links Tab stops at (their nodes) in text order, one inside another after the one around it. */
    int[] linkStops() {
        int count = 0;
        int[] stops = new int[linkStops.length];
        for (int i = 0; i < linkStops.length; i++) {
            if (!linkStops[i] || !linkShows(i)) continue;
            int at = count++;
            // The core lists a link after those inside it.
            for (; at > 0; at--) {
                int before = stops[at - 1];
                int order = Integer.compare(links[before * 3], links[i * 3]);
                if (order == 0) order = Integer.compare(links[i * 3 + 1], links[before * 3 + 1]);
                if (order <= 0) break;
                stops[at] = before;
            }
            stops[at] = i;
        }
        int[] nodes = new int[count];
        for (int i = 0; i < count; i++) nodes[i] = linkNode(stops[i]);
        return nodes;
    }

    /** The bounds (view pixels) of the link's characters that show, or null when none does. */
    android.graphics.Rect linkBounds(int node) {
        int i = linkIndex(node);
        if (i < 0 || layout == null) return null;
        float[] boxes = TextLayouts.rangeRects(layout, links[i * 3], links[i * 3 + 1], 1f);
        android.graphics.RectF all = new android.graphics.RectF();
        for (int b = 0; b + 3 < boxes.length; b += 4) {
            if (boxes[b + 1] < shownHeight) {
                all.union(boxes[b], boxes[b + 1], boxes[b] + boxes[b + 2], Math.min(boxes[b + 1] + boxes[b + 3], shownHeight));
            }
        }
        if (all.isEmpty()) return null;
        all.offset(contentX, contentY);
        android.graphics.Rect bounds = new android.graphics.Rect();
        all.roundOut(bounds);
        return bounds;
    }

    /** Whether a key's release presses now: Return and Space press the link with the focus, a screen reader the text. */
    private boolean keyClick;

    @Override
    public boolean onKeyUp(int code, android.view.KeyEvent e) {
        keyClick = true;
        try {
            return super.onKeyUp(code, e);
        } finally {
            keyClick = false;
        }
    }

    boolean hasLinks() {
        return linkEvents.length > 0;
    }

    /**
     * The pressable span under ({@code x}, {@code y}) (view pixels): its
     * index, or -1.
     */
    int linkAt(float x, float y) {
        if (layout == null || linkEvents.length == 0) return -1;
        float lx = x - contentX, ly = y - contentY;
        float slack = 4 * getResources().getDisplayMetrics().density;
        if (ly < -slack || ly > layout.getHeight() + slack) return -1;
        int line = layout.getLineForVertical((int) ly);
        if (lx < layout.getLineLeft(line) - slack || lx > layout.getLineRight(line) + slack) return -1;
        long hit = TextLayouts.hitTest(layout, lx, ly, 1f);
        int offset = TextLayouts.hitOffset(hit);
        // The nearest caret: the character is the one before it when the
        // point is left of the caret, and when it ends a wrapped line.
        boolean before = TextLayouts.hitUpstream(hit);
        if (!before && offset > layout.getLineStart(line)) {
            before = lx < TextLayouts.caretRect(layout, offset, false, 1f)[0];
        }
        if (before) offset--;
        int best = -1;
        for (int i = 0; i < linkEvents.length; i++) {
            int start = links[i * 3], end = links[i * 3 + 1];
            if (offset < start || offset >= end) continue;
            if (best < 0 || end - start < links[best * 3 + 1] - links[best * 3]) best = i;
        }
        return best;
    }

    int linkNode(int link) {
        return links[link * 3 + 2];
    }

    long linkEvents(int link) {
        return linkEvents[link];
    }

    void setLayout(Layout layout, float x, float y, float width, float height) {
        boolean changed = this.layout == null || !android.text.TextUtils.equals(this.layout.getText(), layout.getText());
        // New text: the selection's offsets mean nothing in it.
        if (changed && own != null) own.clear();
        if (changed && mounter.selectedArea != null) mounter.selectedArea.textChanged(this);
        boolean told = changed && this.layout != null;
        this.layout = layout;
        this.contentX = x;
        this.contentY = y;
        this.contentWidth = width;
        this.contentHeight = height;
        int shown = TextLayouts.shownLines(layout);
        this.shownHeight = shown < layout.getLineCount()
                ? Math.min(height, shown > 0 ? layout.getLineBottom(shown - 1) : 0)
                : height;
        // Measured heights are exact (a fractional line height), the layout's
        // lines whole pixels: up to a pixel taller than the box is no cut.
        this.cut = shown < layout.getLineCount() || layout.getLineTop(layout.getLineCount()) > height + 1;
        CharSequence text = layout.getText();
        decorated = text instanceof android.text.Spanned
                && ((android.text.Spanned) text).getSpans(0, text.length(), TextLayouts.Decoration.class).length > 0;
        overlaps = overlaps(layout);
        ink = measureInk(shown);
        invalidate();
        // Directly, as `Box.reportInside` does: the invalidation of an empty text, or one out of a window, reaches no
        // parent, which would go on clipping glyphs that now reach past the box.
        if (getParent() instanceof Box) ((Box) getParent()).recheck(this);
        if (told) reportText();
    }

    /**
     * Tells accessibility services that the text is another, as `TextView.setText` does: they hold the node they read,
     * and TalkBack speaks a live region's change from this event alone. A label is read in the text's place, and
     * reports its own changes. In a list's cell that now shows another row no text changed, which a live region would
     * speak: the cell has them read again ({@link Mounter#inCellShown}).
     */
    private void reportText() {
        AccessibilityManager manager = mounter.host.accessibility();
        if (manager == null || !manager.isEnabled() || getContentDescription() != null || !isShown()
                || !isImportantForAccessibility() || mounter.inCellShown(this)) return;
        if (getAccessibilityLiveRegion() != ACCESSIBILITY_LIVE_REGION_NONE) {
            A11y.sendContentChange(this, AccessibilityEvent.CONTENT_CHANGE_TYPE_TEXT);
        } else if (getParent() != null) {
            // The framework merges these, at most one every 100 ms.
            getParent().notifySubtreeAccessibilityStateChanged(this, this, AccessibilityEvent.CONTENT_CHANGE_TYPE_TEXT);
        }
        // A text around it is read with these words in it.
        for (ViewParent at = getParent(); at instanceof View; at = at.getParent()) {
            if (at instanceof TextBox) {
                ((TextBox) at).reportText();
                return;
            }
        }
    }

    /**
     * Where its glyphs reach, in this view's pixels (left, top, right, bottom), measured as the layout is set; null
     * when it is not measured (before API 29, a right-to-left run, a tab, an ellipsis, justified text, a text shadow,
     * decorations or span backgrounds), and then it is not known to draw inside ({@link #drawsInside}).
     */
    private float[] ink;
    private static final android.graphics.Rect INK = new android.graphics.Rect();
    private static final android.text.TextPaint RUN = new android.text.TextPaint();

    /**
     * The glyphs' reach over the first {@code shown} lines: each run of one paint (its metric spans applied) measured
     * by {@code Paint.getTextBounds}, which shapes as the layout did (Minikin's cache keeps what it shaped), at its
     * position on its line.
     */
    private float[] measureInk(int shown) {
        if (android.os.Build.VERSION.SDK_INT < 29) return null;
        android.text.TextPaint base = layout.getPaint();
        if (base.getShadowLayerRadius() > 0) return null;
        CharSequence text = layout.getText();
        android.text.Spanned spanned = text instanceof android.text.Spanned ? (android.text.Spanned) text : null;
        int length = text.length();
        if (spanned != null && (spanned.getSpans(0, length, TextLayouts.Decoration.class).length > 0
                || spanned.getSpans(0, length, TextLayouts.Background.class).length > 0
                || spanned.getSpans(0, length, android.text.style.ReplacementSpan.class).length > 0)) {
            return null;
        }
        // Its lines spread past their runs' advances, to positions not measured here.
        if (TextLayouts.justified(layout)) return null;
        android.text.TextPaint tp = RUN;
        float left = Float.MAX_VALUE, top = Float.MAX_VALUE, right = -Float.MAX_VALUE, bottom = -Float.MAX_VALUE;
        for (int line = 0; line < shown; line++) {
            if (layout.getParagraphDirection(line) != Layout.DIR_LEFT_TO_RIGHT || layout.getLineContainsTab(line)
                    || layout.getEllipsisCount(line) > 0) {
                return null;
            }
            int start = layout.getLineStart(line), end = layout.getLineVisibleEnd(line);
            if (rightToLeft(text, start, end)) return null;
            int baseline = layout.getLineBaseline(line);
            for (int at = start; at < end; ) {
                int next = spanned == null ? end
                        : spanned.nextSpanTransition(at, end, android.text.style.MetricAffectingSpan.class);
                tp.set(base);
                if (spanned != null) {
                    for (android.text.style.MetricAffectingSpan span
                            : spanned.getSpans(at, next, android.text.style.MetricAffectingSpan.class)) {
                        span.updateMeasureState(tp);
                    }
                }
                tp.getTextBounds(text, at, next, INK);
                if (!INK.isEmpty()) {
                    float x = drawn().getPrimaryHorizontal(at);
                    float y = baseline + tp.baselineShift;
                    left = Math.min(left, x + INK.left);
                    right = Math.max(right, x + INK.right);
                    top = Math.min(top, y + INK.top);
                    bottom = Math.max(bottom, y + INK.bottom);
                }
                at = next;
            }
        }
        if (left > right) return new float[] {0, 0, 0, 0};
        return new float[] {contentX + left, contentY + top, contentX + right, contentY + bottom};
    }

    /** Whether {@code chars} has a right-to-left character in [{@code start}, {@code end}): its runs reorder. */
    private static boolean rightToLeft(CharSequence chars, int start, int end) {
        for (int i = start; i < end; i++) {
            switch (Character.getDirectionality(chars.charAt(i))) {
                case Character.DIRECTIONALITY_RIGHT_TO_LEFT:
                case Character.DIRECTIONALITY_RIGHT_TO_LEFT_ARABIC:
                case Character.DIRECTIONALITY_RIGHT_TO_LEFT_EMBEDDING:
                case Character.DIRECTIONALITY_RIGHT_TO_LEFT_OVERRIDE:
                case Character.DIRECTIONALITY_RIGHT_TO_LEFT_ISOLATE:
                case Character.DIRECTIONALITY_FIRST_STRONG_ISOLATE:
                    return true;
                default:
            }
        }
        return false;
    }

    /**
     * Whether all it draws stays inside its bounds ({@code Box.drawsInside}): its glyphs as measured
     * ({@link #ink}), its decor, no attachment, selection, highlighted area or link with the focus.
     */
    boolean drawsInside() {
        float[] k = ink;
        if (k == null || getChildCount() > 0 || areaStart >= 0 || focusedLink != 0 || !decor.drawsInside()) return false;
        return k[0] >= 0 && k[1] >= 0 && k[2] <= getWidth() && k[3] <= getHeight();
    }

    /**
     * Whether {@link #onDraw}'s text may draw in {@code [rx0, ry0, rx1, ry1]} in local coords: its clip rect (an em
     * above the box to the last shown line), or, when the text is not cut, its lines and an em above and below them.
     */
    boolean textIntersects(float rx0, float ry0, float rx1, float ry1) {
        if (layout == null) return false;
        float x0 = contentX, y0 = contentY;
        float x1 = x0 + Math.max(contentWidth, layout.getWidth());
        float y1 = y0 + shownHeight;
        float em = layout.getPaint().getTextSize();
        y0 -= em;
        if (!cut) {
            y1 = Math.max(y1, contentY + layout.getLineTop(layout.getLineCount())) + em;
        }
        return x1 > rx0 && x0 < rx1 && y1 > ry0 && y0 < ry1;
    }

    @Override
    protected void onDraw(Canvas canvas) {
        if (layout == null) return;
        canvas.save();
        canvas.translate(contentX, contentY);
        // Lines past the box, and past `numberOfLines` (`text-clip`, which
        // StaticLayout lays out), do not draw. Text that is not cut is not
        // clipped: its glyphs may reach past the box (see `cut`). Lines are
        // cut at the bottom only: the first line's accents may rise past the top.
        int clipped = canvas.save();
        if (cut) clipShown(canvas);
        drawBackgrounds(canvas);
        if (areaStart >= 0) highlight(canvas, Math.min(areaStart, layout.getText().length()),
                Math.min(areaEnd, layout.getText().length()));
        int focused = focusedLink != 0 ? linkIndex(focusedLink) : -1;
        if (focused >= 0) highlight(canvas, links[focused * 3], Math.min(links[focused * 3 + 1], layout.getText().length()));
        canvas.restoreToCount(clipped);
        if (decor.clipsBackgroundToText()) {
            // `backgroundClip: "text"`: the glyphs drawn into a layer, then the
            // background (fill, gradients over the whole box) kept where they
            // drew. The text draws over it in its own color, as in CSS.
            float em = layout.getPaint().getTextSize();
            int saved = canvas.saveLayer(-em, -em, Math.max(contentWidth, layout.getWidth()) + em,
                    Math.max(shownHeight, layout.getLineTop(layout.getLineCount())) + em, null);
            int lines = canvas.save();
            if (cut) clipShown(canvas);
            TextLayouts.drawCoverage(drawn(), canvas);
            canvas.restoreToCount(lines);
            canvas.translate(-contentX, -contentY);
            decor.drawClippedBackground(canvas);
            canvas.restoreToCount(saved);
        }
        if (colored || transitioning) {
            // An animated `color`, or a transition of the text's color: the
            // text drawn as is into a layer, then painted over in the color
            // where it drew (antialiasing kept). The layer reaches an em past
            // the lines, as far as `textIntersects` counts glyphs drawing.
            float em = layout.getPaint().getTextSize();
            int saved = canvas.saveLayer(-em, -em, Math.max(contentWidth, layout.getWidth()) + em,
                    Math.max(shownHeight, layout.getLineTop(layout.getLineCount())) + em, null);
            drawText(canvas);
            canvas.drawColor(colored ? color : transitionColor, android.graphics.PorterDuff.Mode.SRC_IN);
            canvas.restoreToCount(saved);
        } else {
            drawText(canvas);
        }
        canvas.restore();
    }

    /**
     * The highlight a selection draws in {@code color} ({@code selectionColor}): a translucent color as the app wrote
     * it, an opaque one a tint at a third, as the platform's own highlight (Rust's
     * {@code nsh_core::selection::highlight_color}, which the other platforms use).
     */
    static int highlightColor(int color) {
        return (color >>> 24) == 0xff ? (color & 0x00ffffff) | 0x55000000 : color;
    }

    /** Draws the selection's highlight over [{@code start}, {@code end}). */
    private void highlight(Canvas canvas, int start, int end) {
        if (start >= end) return;
        if (highlightPaint == null) {
            highlightPaint = new android.graphics.Paint();
            int color;
            if (selectionColor != null) {
                color = highlightColor(selectionColor);
            } else {
                android.content.res.TypedArray a =
                        getContext().obtainStyledAttributes(new int[] {android.R.attr.textColorHighlight});
                color = a.getColor(0, 0x553b82f6);
                a.recycle();
            }
            highlightPaint.setColor(color);
        }
        android.graphics.Path path = selectionPath();
        geometry().getSelectionPath(start, end, path);
        canvas.drawPath(path, highlightPaint);
    }

    /** An animated `color` (ARGB) the whole text is drawn in. */
    private boolean colored;
    private int color;

    /** Draws the whole text in {@code color} ({@code on}), or in its own colors. */
    void setColor(boolean on, int color) {
        if (colored == on && this.color == color) return;
        colored = on;
        this.color = color;
        invalidate();
    }

    /** The runs draw all of the text in one color ({@link #uniformColor}); not for several (or none yet). */
    private boolean uniform;
    private int uniformColor;
    /** A transition of the text's color (`transition-colors`), and the color it draws the whole text in now. */
    private android.animation.ValueAnimator colorTransition;
    private int transitionTo;
    private boolean transitioning;
    private int transitionColor;

    /**
     * The text changed to one drawn in {@code to} (unless {@code one} is false: several colors),
     * the view's effects being {@code fx}: its color moves to the new one over the view's
     * transition when that covers colors and the text is one color before and after, as
     * `nsh_core::transition::recolor` decides on the other backends. The new layout is drawn in the
     * color on screen, so no frame lays it out again; a change mid-way starts from where the color
     * is. Unboxed: a text updating live allocates nothing for its color.
     */
    void recolor(boolean one, int to, Effects fx) {
        boolean wasOne = uniform;
        int from = uniformColor;
        uniform = one;
        uniformColor = to;
        Effects.Track colors = fx != null ? fx.track(1) : null;
        boolean covered = colors != null
                // Reduced motion (no animator duration scale): at once.
                && android.animation.ValueAnimator.areAnimatorsEnabled()
                && isAttachedToWindow();
        if (!covered || !one || !wasOne) {
            stopColorTransition();
            return;
        }
        if (from == to) {
            // The same color: a transition running to it goes on.
            if (colorTransition != null && transitionTo != to) stopColorTransition();
            return;
        }
        final int start = transitioning ? transitionColor : from;
        final AnimatorTween tween = colors.transition(colorTransition, null, null, new int[] {start}, new int[] {to});
        android.animation.ValueAnimator running = colorTransition;
        android.animation.ValueAnimator a = android.animation.ValueAnimator.ofFloat(0, 1);
        a.setDuration((long) colors.duration);
        a.setStartDelay((long) colors.delay);
        a.setInterpolator(tween);
        a.addUpdateListener(animation -> {
            if (colorTransition != animation) return;
            transitionColor = tween.color(0);
            invalidate();
        });
        a.addListener(new android.animation.AnimatorListenerAdapter() {
            @Override
            public void onAnimationEnd(android.animation.Animator animation) {
                if (colorTransition != animation) return;
                // Done: the runs' own color (the new one) draws again.
                colorTransition = null;
                transitioning = false;
                invalidate();
            }
        });
        colorTransition = a;
        transitionTo = to;
        if (running != null) running.cancel();
        // The new runs draw in the old color until the first frame.
        transitioning = true;
        transitionColor = start;
        invalidate();
        a.start();
    }

    private void stopColorTransition() {
        android.animation.ValueAnimator running = colorTransition;
        colorTransition = null;
        if (running != null) running.cancel();
        if (transitioning) {
            transitioning = false;
            invalidate();
        }
    }

    private android.graphics.Paint decorationPaint;

    private android.graphics.Path decorationPath;

    private android.graphics.Paint backgroundPaint;

    private android.graphics.RectF backgroundRect;

    /** Span backgrounds: a rounded box on each line a span reaches, its
     * fonts' ascent to descent around the baseline. */
    private void drawBackgrounds(Canvas canvas) {
        CharSequence text = layout.getText();
        if (!(text instanceof android.text.Spanned)) return;
        android.text.Spanned spanned = (android.text.Spanned) text;
        TextLayouts.Background[] backgrounds = spanned.getSpans(0, text.length(), TextLayouts.Background.class);
        if (backgrounds.length == 0) return;
        if (backgroundPaint == null) {
            backgroundPaint = new android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG);
            backgroundRect = new android.graphics.RectF();
        }
        int lines = layout.getLineCount();
        for (TextLayouts.Background bg : backgrounds) {
            int start = spanned.getSpanStart(bg), end = spanned.getSpanEnd(bg);
            backgroundPaint.setColor(bg.color);
            for (int line = layout.getLineForOffset(start); line < lines; line++) {
                int lineStart = layout.getLineStart(line), lineEnd = layout.getLineVisibleEnd(line);
                if (lineStart >= end) break;
                int a = Math.max(start, lineStart), b = Math.min(end, lineEnd);
                if (a >= b) continue;
                float x1 = drawn().getPrimaryHorizontal(a);
                float x2 = b < layout.getLineEnd(line) ? drawn().getPrimaryHorizontal(b) : drawn().getLineRight(line);
                if (layout.getParagraphDirection(line) < 0 && b >= lineEnd) x2 = drawn().getLineLeft(line);
                float baseline = layout.getLineBaseline(line);
                backgroundRect.set(Math.min(x1, x2), baseline - bg.ascentPx - bg.topPx, Math.max(x1, x2), baseline + bg.descentPx + bg.bottomPx);
                float r = Math.min(bg.radiusPx, Math.min(backgroundRect.width(), backgroundRect.height()) / 2);
                canvas.drawRoundRect(backgroundRect, r, r, backgroundPaint);
            }
        }
    }

    /** Clips to the lines shown when they are cut ({@link #cut}): at {@link #shownHeight}, an em above the box. */
    private void clipShown(Canvas canvas) {
        canvas.clipRect(0, -layout.getPaint().getTextSize(), Math.max(contentWidth, layout.getWidth()), shownHeight);
    }

    /** The glyphs and their decorations, clipped to the lines shown. */
    private void drawText(Canvas canvas) {
        int saved = canvas.save();
        if (cut) clipShown(canvas);
        drawn().draw(canvas);
        drawDecorations(canvas);
        canvas.restoreToCount(saved);
    }

    /**
     * Underlines and strikethroughs, across the lines each run covers, clipped as the glyphs are ({@link #drawText}).
     * A solid underline sits where the browser puts it ({@link #autoUnderlineTop}) and breaks where glyph ink crosses
     * it ({@link #skipInkLine}).
     */
    private void drawDecorations(Canvas canvas) {
        CharSequence text = layout.getText();
        if (!(text instanceof android.text.Spanned)) return;
        android.text.Spanned spanned = (android.text.Spanned) text;
        TextLayouts.Decoration[] decorations = spanned.getSpans(0, text.length(), TextLayouts.Decoration.class);
        if (decorations.length == 0) return;
        if (decorationPaint == null) decorationPaint = new android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG);
        int lines = layout.getLineCount();
        float density = getResources().getDisplayMetrics().density;
        for (TextLayouts.Decoration d : decorations) {
            int start = spanned.getSpanStart(d), end = spanned.getSpanEnd(d);
            decorationPaint.setColor(d.color);
            float thickness = d.thicknessPx > 0 ? d.thicknessPx : Math.max(1, d.sizePx / 16);
            decorationPaint.setStrokeWidth(thickness);
            decorationPaint.setStyle(android.graphics.Paint.Style.STROKE);
            switch (d.style) {
                case 2:
                    decorationPaint.setPathEffect(new android.graphics.DashPathEffect(new float[] {0, thickness * 2}, 0));
                    decorationPaint.setStrokeCap(android.graphics.Paint.Cap.ROUND);
                    break;
                case 3:
                    // Its dashes go by each line's length (`line`).
                    decorationPaint.setPathEffect(null);
                    decorationPaint.setStrokeCap(android.graphics.Paint.Cap.BUTT);
                    break;
                default:
                    decorationPaint.setPathEffect(null);
                    decorationPaint.setStrokeCap(android.graphics.Paint.Cap.BUTT);
            }
            for (int line = layout.getLineForOffset(start); line < lines; line++) {
                int lineStart = layout.getLineStart(line), lineEnd = layout.getLineVisibleEnd(line);
                if (lineStart >= end) break;
                // Past the lines shown (clipped away).
                if (cut && layout.getLineTop(line) >= shownHeight) break;
                int a = Math.max(start, lineStart), b = Math.min(end, lineEnd);
                if (a >= b) continue;
                float x1 = drawn().getPrimaryHorizontal(a);
                float x2 = b < layout.getLineEnd(line) ? drawn().getPrimaryHorizontal(b) : drawn().getLineRight(line);
                if (layout.getParagraphDirection(line) < 0 && b >= lineEnd) x2 = drawn().getLineLeft(line);
                // A shifted run's lines go with its glyphs.
                float baseline = layout.getLineBaseline(line) - d.shiftPx;
                if (d.underline) {
                    float y = baseline + (Float.isNaN(d.offsetPx) ? autoUnderlineTop(thickness, density) : d.offsetPx) + thickness / 2;
                    if (d.style == 0) skipInkLine(canvas, spanned, line, a, b, x1, x2, baseline, y, thickness, d.sizePx);
                    else line(canvas, d.style, x1, x2, y, thickness);
                }
                if (d.strike) line(canvas, d.style, x1, x2, baseline - d.sizePx * 0.27f, thickness);
            }
        }
    }

    /**
     * How far below the baseline the top of an underline {@code thicknessPx} thick goes without an offset, in px:
     * {@code max(1, ceil(thickness / 2))} points, as WebKit draws {@code text-underline-position: auto}
     * ({@code nsh_core::TextDecoration::auto_underline}; the thickness without one of its own is a sixteenth of the
     * size).
     */
    static float autoUnderlineTop(float thicknessPx, float density) {
        return Math.max(1f, (float) Math.ceil(thicknessPx / density / 2)) * density;
    }

    /** The paint {@link #inkCrossings} shapes runs with, apart from the layout's, which it leaves alone. */
    private static final android.text.TextPaint INK_PAINT = new android.text.TextPaint();
    private static final android.graphics.Path INK_GLYPH = new android.graphics.Path();
    private static final android.graphics.Path INK_BAND = new android.graphics.Path();
    private static final android.graphics.RectF INK_BOUNDS = new android.graphics.RectF();
    /** {@link #segmentInk}'s results, by font, text, band and direction; cleared when full. UI thread only. */
    private static final java.util.HashMap<InkKey, float[]> INKS = new java.util.HashMap<>();

    /** What the ink of a segment crossing an underline's band depends on: its font, text, band and direction. */
    private static final class InkKey {
        final android.graphics.Typeface typeface;
        final float size, skew, spacing, top, bottom;
        final boolean bold, rtl;
        final String variation, features, text;

        InkKey(android.text.TextPaint p, String text, float top, float bottom, boolean rtl) {
            typeface = p.getTypeface();
            size = p.getTextSize();
            skew = p.getTextSkewX();
            spacing = p.getLetterSpacing();
            bold = p.isFakeBoldText();
            variation = p.getFontVariationSettings();
            features = p.getFontFeatureSettings();
            this.text = text;
            this.top = top;
            this.bottom = bottom;
            this.rtl = rtl;
        }

        @Override
        public boolean equals(Object o) {
            if (!(o instanceof InkKey)) return false;
            InkKey k = (InkKey) o;
            return typeface == k.typeface && size == k.size && skew == k.skew && spacing == k.spacing
                    && top == k.top && bottom == k.bottom && bold == k.bold && rtl == k.rtl && text.equals(k.text)
                    && java.util.Objects.equals(variation, k.variation) && java.util.Objects.equals(features, k.features);
        }

        @Override
        public int hashCode() {
            int h = System.identityHashCode(typeface) * 31 + Float.floatToIntBits(size);
            h = h * 31 + Float.floatToIntBits(skew) + Float.floatToIntBits(spacing) * 3 + (bold ? 1 : 0) + (rtl ? 2 : 0);
            h = h * 31 + Float.floatToIntBits(top) * 7 + Float.floatToIntBits(bottom);
            h = h * 31 + text.hashCode();
            return h * 31 + java.util.Objects.hashCode(variation) * 7 + java.util.Objects.hashCode(features);
        }
    }

    /** The x ranges, in pairs, where glyph ink crosses the band {@link #inkCrossings} measured last. */
    private float[] inkXs = new float[16];
    private int inkCount;

    /**
     * A solid underline {@code thickness} px thick centered on {@code y}, under [{@code a}, {@code b}) of
     * {@code line} from {@code x1} to {@code x2}, broken where the glyphs' ink crosses it, as browsers draw
     * {@code text-decoration-skip-ink: auto}: the band is the line and half a pad (0.08 em of the run's
     * {@code sizePx}) above and below it, each crossing widened by the pad on both sides
     * ({@link TextLayouts.Decoration#skipInk}), pieces under half a point dropped.
     */
    private void skipInkLine(Canvas canvas, android.text.Spanned spanned, int line, int a, int b, float x1, float x2,
                             float baseline, float y, float thickness, float sizePx) {
        float pad = sizePx * 0.08f;
        float top = y - baseline - thickness / 2, bottom = y - baseline + thickness / 2;
        inkCrossings(spanned, line, a, b, top, bottom);
        float point = getResources().getDisplayMetrics().density;
        float[] pieces = TextLayouts.Decoration.skipInk(Math.min(x1, x2), Math.max(x1, x2), inkXs, inkCount, pad,
                point / 2);
        for (int i = 0; i < pieces.length; i += 2) canvas.drawLine(pieces[i], y, pieces[i + 1], y, decorationPaint);
    }

    /**
     * Collects into {@link #inkXs} where the glyphs of [{@code a}, {@code b}) of {@code line} have ink between
     * {@code top} and {@code bottom} px below the baseline: by runs of one font (their spans' typeface, size and
     * weight applied) and one direction, each placed where the layout puts it. Attachments and hidden runs have none.
     */
    private void inkCrossings(android.text.Spanned spanned, int line, int a, int b, float top, float bottom) {
        inkCount = 0;
        boolean paragraphRtl = layout.getParagraphDirection(line) < 0;
        for (int at = a; at < b; ) {
            int next = Math.min(spanned.nextSpanTransition(at, b, android.text.style.MetricAffectingSpan.class),
                    spanned.nextSpanTransition(at, b, TextLayouts.Hidden.class));
            boolean inkless = spanned.getSpans(at, next, android.text.style.ReplacementSpan.class).length > 0
                    || spanned.getSpans(at, next, TextLayouts.Hidden.class).length > 0;
            if (!inkless) {
                android.text.TextPaint tp = INK_PAINT;
                tp.set(layout.getPaint());
                for (android.text.style.MetricAffectingSpan span
                        : spanned.getSpans(at, next, android.text.style.MetricAffectingSpan.class)) {
                    span.updateMeasureState(tp);
                }
                for (int s = at; s < next; ) {
                    boolean rtl = layout.isRtlCharAt(s);
                    int e = s + 1;
                    while (e < next && layout.isRtlCharAt(e) == rtl) e++;
                    // The segment's leading edge: where its direction's caret goes at its start.
                    float origin = rtl == paragraphRtl ? drawn().getPrimaryHorizontal(s) : drawn().getSecondaryHorizontal(s);
                    float[] ink = segmentInk(tp, spanned.subSequence(s, e).toString(), top, bottom, rtl);
                    for (int i = 0; i < ink.length; i += 2) {
                        if (rtl) addInk(origin - ink[i + 1], origin - ink[i]);
                        else addInk(origin + ink[i], origin + ink[i + 1]);
                    }
                    s = e;
                }
            }
            at = next;
        }
    }

    private void addInk(float left, float right) {
        if (inkCount + 2 > inkXs.length) inkXs = java.util.Arrays.copyOf(inkXs, inkXs.length * 2);
        inkXs[inkCount++] = left;
        inkXs[inkCount++] = right;
    }

    /**
     * Where the glyphs of {@code text} in {@code tp}'s font have ink between {@code top} and {@code bottom} px below
     * the baseline, in pairs of distances from its leading edge ({@code rtl}: from its right): each character
     * cluster's outline at its advance, intersected with the band. Cached.
     */
    private static float[] segmentInk(android.text.TextPaint tp, String text, float top, float bottom, boolean rtl) {
        InkKey key = new InkKey(tp, text, top, bottom, rtl);
        float[] ink = INKS.get(key);
        if (ink != null) return ink;
        int n = text.length();
        float[] widths = new float[n];
        tp.getTextWidths(text, 0, n, widths);
        float total = 0;
        for (float w : widths) total += w;
        float em = tp.getTextSize();
        float[] found = new float[8];
        int count = 0;
        float advance = 0;
        for (int i = 0; i < n; ) {
            // A cluster: a character and those after it with no advance of their own (marks, surrogates, ligatures).
            int j = i + 1;
            while (j < n && widths[j] == 0) j++;
            float width = 0;
            for (int k = i; k < j; k++) width += widths[k];
            boolean blank = true;
            for (int k = i; k < j && blank; k++) blank = Character.isWhitespace(text.charAt(k));
            // A full-em cluster (CJK, kana, hangul, full-width forms) is drawn over, as WebKit draws ideographic
            // scripts (`nsh_core::SkipInk::draws_over`).
            boolean over = em > 0 && width >= em * 0.9f;
            if (!blank && !over) {
                // Laid out left to right from 0: an RTL cluster's place mirrors within the segment.
                float x = rtl ? total - advance - width : advance;
                INK_GLYPH.reset();
                tp.getTextPath(text, i, j, x, 0, INK_GLYPH);
                INK_BAND.reset();
                INK_BAND.addRect(x - em, top, x + width + em, bottom, android.graphics.Path.Direction.CW);
                if (INK_GLYPH.op(INK_BAND, android.graphics.Path.Op.INTERSECT) && !INK_GLYPH.isEmpty()) {
                    INK_GLYPH.computeBounds(INK_BOUNDS, true);
                    if (INK_BOUNDS.right > INK_BOUNDS.left) {
                        if (count + 2 > found.length) found = java.util.Arrays.copyOf(found, found.length * 2);
                        // From the leading edge.
                        found[count++] = rtl ? total - INK_BOUNDS.right : INK_BOUNDS.left;
                        found[count++] = rtl ? total - INK_BOUNDS.left : INK_BOUNDS.right;
                    }
                }
            }
            advance += width;
            i = j;
        }
        ink = java.util.Arrays.copyOf(found, count);
        if (INKS.size() >= 256) INKS.clear();
        INKS.put(key, ink);
        return ink;
    }

    /** One decoration line centered on {@code y}. */
    private void line(Canvas canvas, int style, float x1, float x2, float y, float thickness) {
        if (x2 < x1) {
            float t = x1;
            x1 = x2;
            x2 = t;
        }
        switch (style) {
            case 1:
                canvas.drawLine(x1, y - thickness, x2, y - thickness, decorationPaint);
                canvas.drawLine(x1, y + thickness, x2, y + thickness, decorationPaint);
                break;
            case 4: {
                float amplitude = thickness * 1.5f, period = Math.max(4, thickness * 4);
                if (decorationPath == null) decorationPath = new android.graphics.Path();
                decorationPath.reset();
                decorationPath.moveTo(x1, y);
                int steps = Math.max(2, (int) Math.ceil((x2 - x1) / period * 8));
                for (int i = 1; i <= steps; i++) {
                    float t = (x2 - x1) * i / steps;
                    decorationPath.lineTo(x1 + t, y + amplitude * (float) Math.sin(t / period * Math.PI * 2));
                }
                canvas.drawPath(decorationPath, decorationPaint);
                break;
            }
            case 3: {
                // Whole dashes at both ends.
                float gap = TextLayouts.Decoration.dashGap(x2 - x1, thickness);
                decorationPaint.setPathEffect(
                        gap > 0 ? new android.graphics.DashPathEffect(new float[] {thickness * 3, gap}, 0) : null);
                canvas.drawLine(x1, y, x2, y, decorationPaint);
                break;
            }
            default:
                canvas.drawLine(x1, y, x2, y, decorationPaint);
        }
    }
}
