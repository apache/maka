package com.longbridge.nsh;

import android.annotation.SuppressLint;
import android.content.Context;
import android.graphics.Canvas;
import android.text.Layout;
import android.view.View;
import android.view.accessibility.AccessibilityNodeInfo;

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
        decor.drawClipped(canvas, this, () -> super.draw(canvas));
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
                || selStart >= 0
                || areaStart >= 0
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
        setBackground(decor);
        setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_YES);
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

    // Selection (`selectable`): a long press selects the word under the
    // finger and shows the floating toolbar (Copy, Select all, Share); the
    // handles (popups, like TextView's, so they are not clipped and take
    // their own touches) move its ends. Text that is not selectable pays
    // nothing: no state, no listener, one check in onDraw.

    /** `selectable`. */
    private boolean selectable;
    /** `selectable={false}`: out of selectable views too. */
    boolean excluded;
    /** It continues the text before it (`ViewProps.continues_text`: a wrapped line's later part). */
    boolean continuesText;
    /** The selectable view whose gesture this touch is ({@link SelectableView}), if any. */
    private SelectableView areaGesture;
    /** What a selectable view has selected here (UTF-16 offsets), or -1. */
    private int areaStart = -1, areaEnd = -1;
    /** `selectionColor`: the highlight and the handles' tint; null: the theme's. */
    private Integer selectionColor;
    /** The selection (UTF-16 offsets), or -1 when there is none. */
    private int selStart = -1, selEnd = -1;
    private android.view.ActionMode mode;
    private SelectionHandle startHandle, endHandle;
    private android.graphics.Paint highlightPaint;
    // Made at first use, like the paints and paths below: most texts are
    // never selected or decorated, and a page mounts hundreds of them.
    private android.graphics.Path selectionPath;

    private android.graphics.Path selectionPath() {
        if (selectionPath == null) selectionPath = new android.graphics.Path();
        return selectionPath;
    }
    private float downX, downY;
    /** The long press selected: the rest of the gesture moves the selection's end. */
    private boolean extending;
    /** The word the long press selected. */
    private int anchorStart, anchorEnd;
    private final Runnable longPress = this::selectWordAtDown;
    private final android.view.ViewTreeObserver.OnPreDrawListener follow = () -> {
        placeHandles();
        return true;
    };

    void setSelectable(boolean selectable, boolean excluded, Integer selectionColor) {
        if (!selectable) clearSelection();
        boolean recolor = !java.util.Objects.equals(this.selectionColor, selectionColor);
        this.selectable = selectable;
        this.excluded = excluded;
        this.selectionColor = selectionColor;
        if (recolor) {
            highlightPaint = null;
            if (startHandle != null) startHandle.tint(selectionColor);
            if (endHandle != null) endHandle.tint(selectionColor);
            if (selStart >= 0 || areaStart >= 0) invalidate();
        }
    }

    /** Where its characters are: {@link TextLayouts#geometry} of its layout. */
    Layout geometry() {
        return TextLayouts.geometry(layout);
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
        // In a selectable view, the area selects (across its texts), not the text.
        if (e.getActionMasked() == android.view.MotionEvent.ACTION_DOWN) {
            areaGesture = excluded ? null : mounter.selectableViewOf(this);
        }
        if (areaGesture != null) {
            forwardPress(e, areaGesture.selecting());
            forwardTaps(e, areaGesture.selecting());
            return areaGesture.onTextTouch(this, e);
        }
        if (!selectable) return press != null && press.onTouchEvent(e);
        forwardPress(e, extending);
        forwardTaps(e, extending);
        switch (e.getActionMasked()) {
            case android.view.MotionEvent.ACTION_DOWN:
                downX = e.getX();
                downY = e.getY();
                extending = false;
                // A long press makes a new selection; a tap ends this one
                // (`Mounter.touchUp`), a scroll keeps it.
                removeCallbacks(longPress);
                postDelayed(longPress, android.view.ViewConfiguration.getLongPressTimeout());
                break;
            case android.view.MotionEvent.ACTION_MOVE: {
                if (extending) {
                    // From the word first selected to the finger, either way.
                    int offset = offsetAt(e.getX(), e.getY());
                    if (offset >= 0 && offset < anchorStart) setSelection(offset, anchorEnd, false);
                    else if (offset >= 0) setSelection(anchorStart, Math.max(offset, anchorEnd), false);
                    break;
                }
                float slop = android.view.ViewConfiguration.get(getContext()).getScaledTouchSlop();
                if (Math.hypot(e.getX() - downX, e.getY() - downY) > slop) removeCallbacks(longPress);
                break;
            }
            case android.view.MotionEvent.ACTION_UP:
            case android.view.MotionEvent.ACTION_CANCEL:
                removeCallbacks(longPress);
                if (extending) {
                    extending = false;
                    showToolbar();
                }
                break;
            default:
                break;
        }
        return true;
    }

    /** The long press: selects the word under the finger. */
    private void selectWordAtDown() {
        if (layout == null || layout.getText().length() == 0) return;
        long hit = hitAt(downX, downY);
        // The character under the finger: the one before a caret at a wrapped line's end.
        int offset = TextLayouts.hitOffset(hit) - (TextLayouts.hitUpstream(hit) ? 1 : 0);
        if (offset < 0) return;
        CharSequence text = layout.getText();
        int length = text.length();
        int at = Math.min(offset, length - 1);
        java.text.BreakIterator words = java.text.BreakIterator.getWordInstance();
        words.setText(text.toString());
        int start = words.preceding(at + 1), end = words.following(at);
        if (start == java.text.BreakIterator.DONE) start = 0;
        if (end == java.text.BreakIterator.DONE) end = length;
        if (end <= start) end = Math.min(length, start + 1);
        performHapticFeedback(android.view.HapticFeedbackConstants.LONG_PRESS);
        // Scroll views around keep out of the rest of the gesture.
        if (getParent() != null) getParent().requestDisallowInterceptTouchEvent(true);
        extending = true;
        anchorStart = start;
        anchorEnd = end;
        setSelection(start, end, false);
    }

    /** The caret nearest to ({@code x}, {@code y}) (view pixels): see {@link TextLayouts#hitTest}. */
    private long hitAt(float x, float y) {
        return TextLayouts.hitTest(layout, x - contentX, y - contentY, 1f);
    }

    /** The character offset nearest to ({@code x}, {@code y}) (view pixels), -1 without text. */
    private int offsetAt(float x, float y) {
        if (layout == null) return -1;
        return TextLayouts.hitOffset(hitAt(x, y));
    }

    /** Selects [{@code start}, {@code end}); with {@code toolbar}, shows the toolbar too. */
    private void setSelection(int start, int end, boolean toolbar) {
        if (layout == null) return;
        int length = layout.getText().length();
        start = Math.max(0, Math.min(start, length));
        end = Math.max(start, Math.min(end, length));
        if (start == end) {
            clearSelection();
            return;
        }
        boolean was = selStart >= 0;
        selStart = start;
        selEnd = end;
        if (!was) {
            if (startHandle == null) {
                SelectionHandle.Owner owner = new SelectionHandle.Owner() {
                    @Override
                    public void handleDown() {
                        if (mode != null) mode.hide(android.view.ViewConfiguration.getDefaultActionModeHideDuration());
                    }

                    @Override
                    public void handleMoved(boolean start, float x, float y) {
                        dragHandle(start, x, y);
                    }

                    @Override
                    public void handleUp() {
                        showToolbar();
                    }
                };
                startHandle = new SelectionHandle(this, true, selectionColor, owner);
                endHandle = new SelectionHandle(this, false, selectionColor, owner);
            }
            getViewTreeObserver().addOnPreDrawListener(follow);
            // One selection per surface.
            if (mounter.selectedArea != null) mounter.selectedArea.clear();
            mounter.selectedText = this;
            mounter.keepSelection();
            mounter.updateBack();
        }
        placeHandles();
        if (toolbar) showToolbar();
        else if (mode != null) mode.invalidateContentRect();
        invalidate();
    }

    /** Ends the selection, its handles and its toolbar. */
    void clearSelection() {
        removeCallbacks(longPress);
        if (selStart < 0) return;
        selStart = selEnd = -1;
        extending = false;
        startHandle.dismiss();
        endHandle.dismiss();
        getViewTreeObserver().removeOnPreDrawListener(follow);
        if (mounter.selectedText == this) {
            mounter.selectedText = null;
            mounter.updateBack();
        }
        android.view.ActionMode m = mode;
        mode = null;
        if (m != null) m.finish();
        invalidate();
    }

    /** Whether the screen point is on this view or one of its handles. */
    boolean selectionContains(float rawX, float rawY) {
        if (startHandle != null && (startHandle.contains(rawX, rawY) || endHandle.contains(rawX, rawY))) return true;
        int[] at = new int[2];
        getLocationOnScreen(at);
        return rawX >= at[0] && rawX < at[0] + getWidth() && rawY >= at[1] && rawY < at[1] + getHeight();
    }

    @Override
    protected void onDetachedFromWindow() {
        clearSelection();
        if (mounter.selectedArea != null) mounter.selectedArea.textChanged(this);
        super.onDetachedFromWindow();
    }

    /** The selected text as a copy gives it ({@link #copied}). */
    private String selectedText() {
        return copied(selStart, selEnd);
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

    private void showToolbar() {
        if (selStart < 0) return;
        if (mode != null) {
            mode.invalidateContentRect();
            mode.hide(0);
            return;
        }
        mode = startActionMode(new android.view.ActionMode.Callback2() {
            @Override
            public boolean onCreateActionMode(android.view.ActionMode m, android.view.Menu menu) {
                menu.add(android.view.Menu.NONE, android.R.id.copy, 0, android.R.string.copy)
                        .setAlphabeticShortcut('c');
                menu.add(android.view.Menu.NONE, android.R.id.selectAll, 1, android.R.string.selectAll)
                        .setAlphabeticShortcut('a');
                // The system's own "Share" label (TextView's), not in the public resources;
                // without it there is no item (labels are never NSH's own words).
                android.content.res.Resources system = android.content.res.Resources.getSystem();
                int share = system.getIdentifier("share", "string", "android");
                if (share != 0) menu.add(android.view.Menu.NONE, android.R.id.shareText, 2, system.getString(share));
                return true;
            }

            @Override
            public boolean onPrepareActionMode(android.view.ActionMode m, android.view.Menu menu) {
                boolean all = layout != null && selStart == 0 && selEnd == layout.getText().length();
                menu.findItem(android.R.id.selectAll).setVisible(!all);
                return true;
            }

            @Override
            public boolean onActionItemClicked(android.view.ActionMode m, android.view.MenuItem item) {
                if (selStart < 0) return false;
                int itemId = item.getItemId();
                if (itemId == android.R.id.copy) {
                    // A selection of hidden characters only leaves the
                    // clipboard as it is.
                    String copied = selectedText();
                    if (!copied.isEmpty()) SystemUi.setClipboard(getContext(), copied);
                    clearSelection();
                    return true;
                }
                if (itemId == android.R.id.selectAll) {
                    setSelection(0, layout.getText().length(), false);
                    m.invalidate();
                    return true;
                }
                if (itemId == android.R.id.shareText) {
                    android.content.Intent send = new android.content.Intent(android.content.Intent.ACTION_SEND)
                            .setType("text/plain")
                            .putExtra(android.content.Intent.EXTRA_TEXT, selectedText());
                    android.content.Intent chooser = android.content.Intent.createChooser(send, null);
                    if (SystemUi.activity(getContext()) == null) {
                        chooser.addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK);
                    }
                    try {
                        getContext().startActivity(chooser);
                    } catch (android.content.ActivityNotFoundException ignored) {
                        // Nothing can share text.
                    }
                    clearSelection();
                    return true;
                }
                return false;
            }

            @Override
            public void onDestroyActionMode(android.view.ActionMode m) {
                // Closed by the system (back, a tap elsewhere): the selection goes too.
                if (mode == m) {
                    mode = null;
                    clearSelection();
                }
            }

            @Override
            public void onGetContentRect(android.view.ActionMode m, View view, android.graphics.Rect out) {
                if (layout == null || selStart < 0) {
                    out.set(0, 0, getWidth(), getHeight());
                    return;
                }
                android.graphics.RectF bounds = new android.graphics.RectF();
                android.graphics.Path path = selectionPath();
                geometry().getSelectionPath(selStart, selEnd, path);
                path.computeBounds(bounds, true);
                out.set(Math.round(contentX + bounds.left), Math.round(contentY + bounds.top),
                        Math.round(contentX + bounds.right), Math.round(contentY + bounds.bottom));
            }
        }, android.view.ActionMode.TYPE_FLOATING);
    }

    /** Puts the handles at the selection's ends (or hides them while the text is off screen). */
    private void placeHandles() {
        if (selStart < 0 || layout == null || !isAttachedToWindow()) return;
        if (!isShown()) {
            startHandle.dismiss();
            endHandle.dismiss();
            return;
        }
        int[] at = new int[2];
        getLocationInWindow(at);
        Layout layout = geometry();
        int startLine = layout.getLineForOffset(selStart);
        startHandle.place(at[0] + contentX + layout.getPrimaryHorizontal(selStart),
                at[1] + contentY + layout.getLineBottom(startLine));
        int endLine = layout.getLineForOffset(selEnd);
        float endX;
        if (endLine > 0 && selEnd == layout.getLineStart(endLine)) {
            // The selection ends at a line break: its handle stays on the line it covers.
            endLine--;
            endX = layout.getLineRight(endLine);
        } else {
            endX = layout.getPrimaryHorizontal(selEnd);
        }
        endHandle.place(at[0] + contentX + endX, at[1] + contentY + layout.getLineBottom(endLine));
    }

    /** A handle moved to the window point ({@code x}, {@code y}): its line bottom. */
    private void dragHandle(boolean start, float x, float y) {
        int[] at = new int[2];
        getLocationInWindow(at);
        // Just above the line's bottom: the line the handle hangs from.
        int offset = offsetAt(x - at[0], y - at[1] - 2 * getResources().getDisplayMetrics().density);
        if (offset < 0 || selStart < 0) return;
        if (start) setSelection(Math.min(offset, selEnd - 1), selEnd, false);
        else setSelection(selStart, Math.max(offset, selStart + 1), false);
    }

    @Override
    public boolean performClick() {
        super.performClick();
        if (press != null) press.click();
        return true;
    }

    /** Screen readers read the text (unless a label replaces it). */
    @Override
    public void onInitializeAccessibilityNodeInfo(AccessibilityNodeInfo info) {
        super.onInitializeAccessibilityNodeInfo(info);
        if (layout != null && getContentDescription() == null) {
            // Hidden runs are not read.
            CharSequence text = layout.getText();
            info.setText(TextLayouts.shown(text, 0, text.length()));
        }
        if (info.getClassName() == null || info.getClassName().equals(View.class.getName())) {
            info.setClassName("android.widget.TextView");
        }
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

    void setLinks(int[] links, long[] events) {
        this.links = links;
        this.linkEvents = events;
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
        if (selStart >= 0 && changed) clearSelection();
        if (changed && mounter.selectedArea != null) mounter.selectedArea.textChanged(this);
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
                    float x = layout.getPrimaryHorizontal(at);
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
     * ({@link #ink}), its decor, no attachment, selection or highlighted area.
     */
    boolean drawsInside() {
        float[] k = ink;
        if (k == null || getChildCount() > 0 || selStart >= 0 || areaStart >= 0 || !decor.drawsInside()) return false;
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
        if (selStart >= 0) highlight(canvas, selStart, selEnd);
        else if (areaStart >= 0) highlight(canvas, Math.min(areaStart, layout.getText().length()),
                Math.min(areaEnd, layout.getText().length()));
        canvas.restoreToCount(clipped);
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
        boolean covered = fx != null && (fx.transitionProps & 1) != 0
                && fx.transitionDuration + fx.transitionDelay > 0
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
        final int end = to;
        android.animation.ValueAnimator running = colorTransition;
        android.animation.ValueAnimator a = android.animation.ValueAnimator.ofFloat(0, 1);
        a.setDuration((long) fx.transitionDuration);
        a.setStartDelay((long) fx.transitionDelay);
        a.setInterpolator(fx.transitionInterpolator());
        a.addUpdateListener(animation -> {
            if (colorTransition != animation) return;
            transitionColor = Mounter.lerpColor(start, end, (float) animation.getAnimatedValue());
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
        transitionTo = end;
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
                float x1 = layout.getPrimaryHorizontal(a);
                float x2 = b < layout.getLineEnd(line) ? layout.getPrimaryHorizontal(b) : layout.getLineRight(line);
                if (layout.getParagraphDirection(line) < 0 && b >= lineEnd) x2 = layout.getLineLeft(line);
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
        layout.draw(canvas);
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
                float x1 = layout.getPrimaryHorizontal(a);
                float x2 = b < layout.getLineEnd(line) ? layout.getPrimaryHorizontal(b) : layout.getLineRight(line);
                if (layout.getParagraphDirection(line) < 0 && b >= lineEnd) x2 = layout.getLineLeft(line);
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
                    float origin = rtl == paragraphRtl ? layout.getPrimaryHorizontal(s) : layout.getSecondaryHorizontal(s);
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
