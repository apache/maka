package com.longbridge.nsh;

import android.text.Layout;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;

/**
 * A selectable view (`ViewProps.selectable_view`): one selection across the
 * texts of the view's subtree that are not `selectable={false}`, in
 * document order (an area inside another is part of the outer one).
 *
 * <p>The selection itself (which text, which offset, words, handles, what a
 * copy gives) is nsh-core's model, run in Rust on this thread through JNI
 * (`selectable_view.rs`), so every backend selects alike; this class finds
 * the texts, turns touches into its gestures and draws what it selected.
 * The texts' content goes over when it changes, their frames (area
 * coordinates, dp) with every gesture; the model hit-tests through
 * {@link #offsetAt}. A long press on a text of the area selects the word
 * there (with the long press haptic) and the rest of the gesture extends
 * the selection; the handles ({@link SelectionHandle}) move its ends, each
 * change with the text handles' tick; the floating toolbar copies,
 * selects all or shares; a touch elsewhere ends it. One selection per
 * surface. A `selectable` text outside an area is an area of one text.
 */
final class SelectableView implements SelectionHandle.Owner {
    // `nativeGesture`'s kinds (`selectable_view.rs`).
    private static final int SELECT_WORD = 0;
    private static final int DRAG = 1;
    private static final int MOVE_START = 2;
    private static final int MOVE_END = 3;
    private static final int SELECT_ALL = 4;

    private static native long nativeCreate();

    private static native void nativeDestroy(long handle);

    private static native boolean nativeSetTexts(long handle, SelectableView area, String[] contents, int[] keys, boolean[] continues, int document, int[] lines, float[] frames, String[] chromes, float[] chromeFrames);

    private static native boolean nativeGesture(long handle, SelectableView area, float[] frames, int kind, float x, float y);

    private static native int[] nativeRanges(long handle, SelectableView area);

    private static native int[] nativeBounds(long handle);

    private static native String nativeText(long handle, SelectableView area);

    private static native int[] nativeEnds(long handle, SelectableView area);

    private static native int nativeStart(long handle, SelectableView area);

    private static native int[] nativeReadingOrder(int count, float[] runs);

    private static native int[] nativeKept(long handle);

    private final Mounter mounter;
    /** The area's view. */
    final View view;
    /** The area's node id. */
    private final int id;
    /** The selected text last reported to the area's {@code onSelectionChange}. */
    private String reported = "";
    /** Its ends (anchor node, offset, focus node, offset; empty for none). */
    private int[] reportedEnds = new int[0];
    /** Whether the last report was emitted during an active selection drag. */
    private boolean reportedDragging;
    /** The box last reported ({@link #selectedBox}), and where the area was in its window then. */
    private android.graphics.RectF reportedBox;
    private int reportedX, reportedY;
    /** The area's view is gone: clearing reports nothing. */
    private boolean removed;
    /** The native model while there is a selection, else 0. */
    private long handle;
    /** The texts taking part, in document order (while there is a selection). */
    private final java.util.ArrayList<TextBox> texts = new java.util.ArrayList<>();
    /** Each text's content origin in the area (px, x and y), as of the last frames. */
    private float[] origins = new float[0];
    /** The texts drawing a highlight. */
    private final java.util.ArrayList<TextBox> highlighted = new java.util.ArrayList<>();
    private SelectionHandle startHandle, endHandle;
    /** The color the handles are tinted in (`selectionColor`; null: the theme's). */
    private Integer handleColor;
    /** A dragged handle passed the other: each marks the other end until the finger lifts. */
    private boolean swapped;
    android.view.ActionMode mode;
    /** The app's menu replacing the system's ({@code contextMenu}), null when unset. */
    private MenuEntry[] appMenu;
    /** The loaded icons of {@link #appMenu}, by URI. */
    private final java.util.HashMap<String, Images.Image> icons = new java.util.HashMap<>();
    /** Every line the view shows, when it mounts only those in view ({@code encode.rs}'s token), 0 none. */
    private int document;

    /** An item of the app's (`id` -1: a separator, which starts a new group). */
    static final class MenuEntry {
        final int id;
        final boolean enabled;
        final String label;
        /** The image beside the label (null: none), as an image view's source. */
        final String icon;

        MenuEntry(int id, boolean enabled, String label, String icon) {
            this.id = id;
            this.enabled = enabled;
            this.label = label;
            this.icon = icon;
        }
    }

    /** The first menu item id of the app's items (above the system's ids). */
    private static final int APP_ITEM = 0x10000;
    /** The text the touch went down on, and where (screen). */
    private TextBox touched;
    private float downX, downY;
    /** The long press selected: the rest of the gesture extends the selection. */
    private boolean extending;
    private boolean handleDragging() {
        return (startHandle != null && startHandle.dragging())
                || (endHandle != null && endHandle.dragging());
    }
    private boolean recollectPosted;
    private android.view.ViewTreeObserver observer;
    private final int[] at = new int[2], at2 = new int[2];
    private final android.graphics.Path path = new android.graphics.Path();
    private final Runnable longPress = this::selectWordAtDown;
    private final Runnable recollect = this::recollect;
    /** The area's width the toolbar was laid out for. */
    private int toolbarWidth;
    private final android.view.ViewTreeObserver.OnPreDrawListener follow = () -> {
        follow();
        return true;
    };

    SelectableView(Mounter mounter, View view, int id) {
        this.mounter = mounter;
        this.view = view;
        this.id = id;
    }

    /**
     * Sets the app's menu replacing the system's ({@code contextMenu}); null
     * restores the system's menu. An empty menu hides the toolbar. An open
     * toolbar is refilled in place, without restarting it during a drag.
     */
    void setContextMenu(MenuEntry[] menu) {
        if (sameMenu(appMenu, menu)) return;
        appMenu = menu;
        if (appMenu != null && appMenu.length == 0) {
            hideToolbar();
            return;
        }
        if (mode != null) {
            loadIcons();
            android.view.ActionMode open = mode;
            open.getMenu().clear();
            fillMenu(open.getMenu());
            open.invalidate();
        } else if (!extending && !handleDragging()) {
            showToolbar();
        }
    }

    private static boolean sameMenu(MenuEntry[] a, MenuEntry[] b) {
        if (a == b) return true;
        if (a == null || b == null || a.length != b.length) return false;
        for (int i = 0; i < a.length; i++) {
            if (a[i].id != b[i].id || a[i].enabled != b[i].enabled
                    || !java.util.Objects.equals(a[i].label, b[i].label)) return false;
        }
        return true;
    }

    /** Closes the system's floating toolbar without clearing the selection. */
    private void hideToolbar() {
        android.view.ActionMode m = mode;
        mode = null;
        if (m != null) m.finish();
    }

    /** Before each frame while there is a selection: the handles, the toolbar and the reported box follow the text. */
    private void follow() {
        placeHandles();
        if (handle != 0 && mounter.wants(id, Native.SELECTION_CHANGE) && moved(empty() ? null : selectedBox())) {
            reportCurrent();
        }
        if (mode == null) return;
        // Laid out again at another width (the phone turned): the toolbar is measured again too.
        if (view.getWidth() != toolbarWidth) {
            toolbarWidth = view.getWidth();
            mode.invalidate();
        }
        // Scrolled with its text: the toolbar goes along.
        mode.invalidateContentRect();
    }

    /** The area's view is gone: ends the selection without reporting it. */
    void remove() {
        removed = true;
        clear();
    }

    /**
     * Reports the selected text, where it starts in the area's copy ({@code nativeStart}), the box around it and
     * its anchor's and focus's text nodes and offsets ({@code nativeEnds}, which the core places in list items) to
     * {@code onSelectionChange} when they changed and JS listens.
     */
    private void reportCurrent() {
        if (handle == 0 || !mounter.wants(id, Native.SELECTION_CHANGE)) return;
        String text = empty() ? "" : nativeText(handle, this);
        int[] ends = empty() ? null : nativeEnds(handle, this);
        report(text != null ? text : "", ends != null ? ends : new int[0], empty() ? null : selectedBox());
    }

    /** Whether {@code box} ({@link #selectedBox}) or the area in its window is elsewhere than last reported. */
    private boolean moved(android.graphics.RectF box) {
        if (!java.util.Objects.equals(box, reportedBox)) return true;
        if (box == null) return false;
        view.getLocationInWindow(at);
        return at[0] != reportedX || at[1] != reportedY;
    }

    private void report(String text, int[] ends, android.graphics.RectF box) {
        boolean dragging = !text.isEmpty() && (extending || handleDragging());
        if ((text.equals(reported) && java.util.Arrays.equals(ends, reportedEnds) && dragging == reportedDragging
                        && !moved(box))
                || !mounter.wants(id, Native.SELECTION_CHANGE)) return;
        reported = text;
        reportedEnds = ends;
        reportedDragging = dragging;
        reportedBox = box;
        if (box != null) {
            view.getLocationInWindow(at);
            reportedX = at[0];
            reportedY = at[1];
        }
        java.util.ArrayList<String> keys = new java.util.ArrayList<>();
        java.util.ArrayList<Object> values = new java.util.ArrayList<>();
        java.util.Collections.addAll(keys, "text", "start", "dragging");
        java.util.Collections.addAll(values, text, handle == 0 ? 0 : nativeStart(handle, this), dragging);
        if (box != null) {
            float d = mounter.density;
            java.util.Collections.addAll(keys, "boundsX", "boundsY", "boundsWidth", "boundsHeight");
            java.util.Collections.addAll(values, box.left / d, box.top / d, box.width() / d, box.height() / d);
        }
        if (ends.length >= 4) {
            java.util.Collections.addAll(keys, "anchorNode", "anchorNodeOffset", "focusNode", "focusNodeOffset");
            java.util.Collections.addAll(values, ends[0], ends[1], ends[2], ends[3]);
        }
        mounter.eventMap(id, Native.SELECTION_CHANGE, keys.toArray(new String[0]), values.toArray());
    }

    /** The box around the highlighted parts of the texts in sight, in the area's coordinates (px); null for none. */
    private android.graphics.RectF selectedBox() {
        android.graphics.RectF all = null, part = new android.graphics.RectF();
        int[] ranges = handle != 0 ? nativeRanges(handle, this) : null;
        view.getLocationInWindow(at);
        int ax = at[0], ay = at[1];
        for (int i = 0; ranges != null && i + 2 < ranges.length; i += 3) {
            if (ranges[i] < 0 || ranges[i] >= texts.size()) continue;
            TextBox t = texts.get(ranges[i]);
            Layout layout = t.geometry();
            if (layout == null || !t.isShown()) continue;
            int length = layout.getText().length();
            layout.getSelectionPath(Math.min(ranges[i + 1], length), Math.min(ranges[i + 2], length), path);
            path.computeBounds(part, true);
            t.getLocationInWindow(at2);
            part.offset(at2[0] - ax + t.contentX(), at2[1] - ay + t.contentY());
            if (all == null) all = new android.graphics.RectF(part);
            else all.union(part);
        }
        return all;
    }

    /** Whether the long press selected and the gesture goes on (presses are cancelled). */
    boolean selecting() {
        return extending;
    }

    /** A touch on {@code text}, one of the area's: the area's gestures. */
    boolean onTextTouch(TextBox text, MotionEvent e) {
        switch (e.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
                touched = text;
                downX = e.getRawX();
                downY = e.getRawY();
                // A long press makes a new selection; a tap ends this one
                // (`Mounter.touchUp`), a scroll keeps it.
                view.removeCallbacks(longPress);
                view.postDelayed(longPress, android.view.ViewConfiguration.getLongPressTimeout());
                break;
            case MotionEvent.ACTION_MOVE: {
                if (extending) {
                    float[] p = toArea(e.getRawX(), e.getRawY());
                    if (gesture(DRAG, p[0], p[1])) tick();
                    view.getLocationOnScreen(at);
                    magnify(-1, e.getRawX() - at[0], e.getRawY() - at[1]);
                    break;
                }
                float slop = android.view.ViewConfiguration.get(view.getContext()).getScaledTouchSlop();
                if (Math.hypot(e.getRawX() - downX, e.getRawY() - downY) > slop) view.removeCallbacks(longPress);
                break;
            }
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_CANCEL:
                view.removeCallbacks(longPress);
                dismissMagnifier();
                if (extending) {
                    extending = false;
                    reportCurrent();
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
        if (!view.isAttachedToWindow() || !begin()) return;
        float[] p = toArea(downX, downY);
        extending = true;
        loadIcons();
        gesture(SELECT_WORD, p[0], p[1]);
        if (empty()) {
            clear();
            return;
        }
        reportCurrent();
        if (touched != null) {
            touched.performHapticFeedback(android.view.HapticFeedbackConstants.LONG_PRESS);
            // Scroll views around keep out of the rest of the gesture.
            if (touched.getParent() != null) touched.getParent().requestDisallowInterceptTouchEvent(true);
        }
    }

    /** {@code ref.selectAll()}: selects every text, with the handles and the toolbar. */
    void selectAll() {
        if (!view.isAttachedToWindow() || (handle == 0 && !begin())) return;
        gesture(SELECT_ALL, 0, 0);
        if (empty()) {
            clear();
            return;
        }
        showToolbar();
    }

    /** Starts a selection: the texts, the model, this surface's only selection. */
    private boolean begin() {
        collect();
        if (texts.isEmpty()) return false;
        if (handle == 0) handle = nativeCreate();
        nativeSetTexts(handle, this, contents(), keys(), continues(), document, lines(), frames(), chromeTexts(), chromeFrames());
        if (mounter.selectedArea != null && mounter.selectedArea != this) mounter.selectedArea.clear();
        mounter.selectedArea = this;
        mounter.keepSelection();
        mounter.updateBack();
        // A long press while there is a selection starts another one: it is followed already.
        if (observer == null) {
            observer = view.getViewTreeObserver();
            observer.addOnPreDrawListener(follow);
        }
        return true;
    }

    /** Ends the selection, its highlight, handles and toolbar. */
    void clear() {
        view.removeCallbacks(longPress);
        dismissMagnifier();
        extending = false;
        if (handle == 0) return;
        long h = handle;
        handle = 0;
        for (TextBox t : highlighted) t.setAreaSelection(-1, -1);
        highlighted.clear();
        texts.clear();
        swapped = false;
        if (startHandle != null) {
            startHandle.dismiss();
            endHandle.dismiss();
        }
        if (observer != null && observer.isAlive()) observer.removeOnPreDrawListener(follow);
        observer = null;
        if (mounter.selectedArea == this) {
            mounter.selectedArea = null;
            mounter.updateBack();
        }
        if (mounter.handle() != 0) Native.keepRendered(mounter.handle(), new int[0]);
        android.view.ActionMode m = mode;
        mode = null;
        if (m != null) m.finish();
        nativeDestroy(h);
        if (removed) {
            reported = "";
            reportedEnds = new int[0];
            reportedDragging = false;
            reportedBox = null;
        } else {
            report("", new int[0], null);
        }
    }

    /** Whether the screen point is on one of the handles (a touch there keeps the selection). */
    boolean selectionContains(float rawX, float rawY) {
        return startHandle != null && (startHandle.contains(rawX, rawY) || endHandle.contains(rawX, rawY));
    }

    /** A text got new content or left the window: the selection follows the area's texts. */
    void textChanged(TextBox text) {
        if (handle == 0 || recollectPosted) return;
        if (!texts.contains(text) && !inside(text)) return;
        // After the batch: the views it inserts are in place by then.
        recollectPosted = true;
        view.post(recollect);
    }

    /** The view's lines are now {@code token}'s: the selection follows, though no text here may have changed. */
    void setDocument(int token) {
        if (document == token) return;
        document = token;
        if (handle == 0 || recollectPosted) return;
        recollectPosted = true;
        view.post(recollect);
    }

    private boolean inside(View v) {
        for (Object p = v; p instanceof View; p = ((View) p).getParent()) {
            if (p == view) return true;
        }
        return false;
    }

    private void recollect() {
        recollectPosted = false;
        if (handle == 0) return;
        if (!view.isAttachedToWindow()) {
            clear();
            return;
        }
        collect();
        // With a document, the selection may be in lines no text shows now.
        if (texts.isEmpty() && document == 0) {
            clear();
            return;
        }
        nativeSetTexts(handle, this, contents(), keys(), continues(), document, lines(), frames(), chromeTexts(), chromeFrames());
        update();
        if (empty() && !extending) clear();
    }

    /** Each view group's children, as {@code nativeReadingOrder} reads them. */
    private float[] runs = new float[64];
    private int runsLength;

    /**
     * The texts of the subtree that take part, depth first, in reading order: a virtual list's recycled
     * cells are mounted in no particular order ({@code nativeReadingOrder} has the rule).
     */
    private void collect() {
        texts.clear();
        chromes.clear();
        chrome = null;
        runsLength = 0;
        collect(view);
        if (texts.size() < 2) return;
        int[] order = nativeReadingOrder(texts.size(), java.util.Arrays.copyOf(runs, runsLength));
        if (order == null || order.length != texts.size()) return;
        java.util.ArrayList<TextBox> listed = new java.util.ArrayList<>(texts);
        java.util.ArrayList<TextBox> listedChromes = new java.util.ArrayList<>(chromes);
        for (int i = 0; i < order.length; i++) {
            texts.set(i, listed.get(order[i]));
            chromes.set(i, listedChromes.get(order[i]));
        }
    }

    /**
     * For each text, the text left out ({@code selectable={false}}) listed last before it, or null: maybe its
     * list marker, which a copy puts before it ({@code selection::marker_of} decides).
     */
    private final java.util.ArrayList<TextBox> chromes = new java.util.ArrayList<>();
    /** The text left out listed last while collecting. */
    private TextBox chrome;

    private void collect(View v) {
        if (v instanceof TextBox) {
            TextBox t = (TextBox) v;
            if (t.layout() != null) {
                if (t.excluded) {
                    chrome = t;
                } else {
                    texts.add(t);
                    chromes.add(chrome);
                    chrome = null;
                }
            }
        }
        if (v instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) v;
            int n = group.getChildCount();
            float[] children = new float[n * 6];
            for (int i = 0; i < n; i++) {
                View child = group.getChildAt(i);
                int from = texts.size();
                collect(child);
                children[i * 6] = child.getLeft();
                children[i * 6 + 1] = child.getTop();
                children[i * 6 + 2] = child.getWidth();
                children[i * 6 + 3] = child.getHeight();
                children[i * 6 + 4] = from;
                children[i * 6 + 5] = texts.size();
            }
            if (n > 1) {
                appendRun(n);
                for (float f : children) appendRun(f);
            }
        }
    }

    private void appendRun(float value) {
        if (runsLength == runs.length) runs = java.util.Arrays.copyOf(runs, runs.length * 2);
        runs[runsLength++] = value;
    }

    /** The texts' view ids: the model keeps a selection on its texts as others come and go. */
    private int[] keys() {
        int[] out = new int[texts.size()];
        for (int i = 0; i < out.length; i++) out[i] = texts.get(i).id;
        return out;
    }

    /** Which texts continue the one before them (a wrapped line's later parts): a copy joins them. */
    private boolean[] continues() {
        boolean[] out = new boolean[texts.size()];
        for (int i = 0; i < out.length; i++) out[i] = texts.get(i).continuesText;
        return out;
    }

    /** The line of the area's document each text shows (-1 none). */
    private int[] lines() {
        int[] out = new int[texts.size()];
        for (int i = 0; i < out.length; i++) out[i] = texts.get(i).documentLine;
        return out;
    }

    private String[] contents() {
        String[] out = new String[texts.size()];
        for (int i = 0; i < out.length; i++) out[i] = texts.get(i).layout().getText().toString();
        return out;
    }

    /**
     * The texts' content boxes and horizontal selection margins in the area
     * (dp: x, y, width, height, leftMargin, rightMargin each); updates {@link #origins}.
     */
    private float[] frames() {
        int n = texts.size();
        if (origins.length != n * 2) origins = new float[n * 2];
        float[] out = new float[n * 6];
        float d = mounter.density;
        view.getLocationOnScreen(at);
        for (int i = 0; i < n; i++) {
            TextBox t = texts.get(i);
            t.getLocationOnScreen(at2);
            float x = at2[0] - at[0] + t.contentX(), y = at2[1] - at[1] + t.contentY();
            origins[i * 2] = x;
            origins[i * 2 + 1] = y;
            out[i * 6] = x / d;
            out[i * 6 + 1] = y / d;
            out[i * 6 + 2] = t.contentWidth() / d;
            out[i * 6 + 3] = t.contentHeight() / d;
            out[i * 6 + 4] = t.selectionMarginLeft;
            out[i * 6 + 5] = t.selectionMarginRight;
        }
        return out;
    }

    /** The text of each text's {@link #chromes} entry, or null. */
    private String[] chromeTexts() {
        String[] out = new String[chromes.size()];
        for (int i = 0; i < out.length; i++) {
            TextBox c = chromes.get(i);
            if (c != null && c.layout() != null) out[i] = c.layout().getText().toString();
        }
        return out;
    }

    /** The content boxes of {@link #chromes} in the area (dp: x, y, width, height each; zeros for none). */
    private float[] chromeFrames() {
        float[] out = new float[chromes.size() * 4];
        float d = mounter.density;
        view.getLocationOnScreen(at);
        for (int i = 0; i < chromes.size(); i++) {
            TextBox c = chromes.get(i);
            if (c == null) continue;
            c.getLocationOnScreen(at2);
            out[i * 4] = (at2[0] - at[0] + c.contentX()) / d;
            out[i * 4 + 1] = (at2[1] - at[1] + c.contentY()) / d;
            out[i * 4 + 2] = c.contentWidth() / d;
            out[i * 4 + 3] = c.contentHeight() / d;
        }
        return out;
    }

    /** A screen point in the area (dp). */
    private float[] toArea(float rawX, float rawY) {
        view.getLocationOnScreen(at);
        float d = mounter.density;
        return new float[] {(rawX - at[0]) / d, (rawY - at[1]) / d};
    }

    /**
     * The UTF-16 range {@code start..end} of text {@code i} as a copy gives
     * it (called from Rust within a native call): attachments as their copy
     * texts, without hidden runs ({@link TextBox#copied}).
     */
    String copiedText(int i, int start, int end) {
        if (i < 0 || i >= texts.size()) return "";
        return texts.get(i).copied(start, end);
    }

    /**
     * The model's hit test (called from Rust within a native call): the
     * UTF-16 offset of text {@code i} nearest the area point ({@code x},
     * {@code y}) in dp.
     */
    int offsetAt(int i, float x, float y) {
        if (i < 0 || i >= texts.size() || i * 2 + 1 >= origins.length) return 0;
        Layout layout = texts.get(i).layout();
        if (layout == null) return 0;
        float d = mounter.density;
        // The area's dp to the text's content box in px, where the layout is.
        return TextLayouts.hitOffset(
                TextLayouts.hitTest(layout, x * d - origins[i * 2], y * d - origins[i * 2 + 1], 1f));
    }

    /** A drag moved an end: the tick of Android's text handles (none before Android 8.1). */
    private void tick() {
        if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.O_MR1) {
            view.performHapticFeedback(android.view.HapticFeedbackConstants.TEXT_HANDLE_MOVE);
        }
    }

    /** Runs a gesture of the model at the area point ({@code x}, {@code y}); redraws when it changed. */
    private boolean gesture(int kind, float x, float y) {
        if (handle == 0) return false;
        boolean changed = nativeGesture(handle, this, frames(), kind, x, y);
        if (changed) update();
        return changed;
    }

    private int[] bounds() {
        if (handle == 0) return null;
        int[] b = nativeBounds(handle);
        return b != null && b.length == 4 ? b : null;
    }

    private boolean empty() {
        return bounds() == null;
    }

    /** Draws what the model selected: each text's highlight, the handles, the toolbar's place. */
    private void update() {
        if (handle == 0) return;
        // Scrolled away, the ends' rows must not be recycled.
        int[] kept = nativeKept(handle);
        if (kept != null && mounter.handle() != 0) Native.keepRendered(mounter.handle(), kept);
        reportCurrent();
        int[] ranges = nativeRanges(handle, this);
        java.util.ArrayList<TextBox> now = new java.util.ArrayList<>();
        if (ranges != null) {
            for (int i = 0; i + 2 < ranges.length; i += 3) {
                if (ranges[i] < 0 || ranges[i] >= texts.size()) continue;
                TextBox t = texts.get(ranges[i]);
                t.setAreaSelection(ranges[i + 1], ranges[i + 2]);
                now.add(t);
            }
        }
        for (TextBox t : highlighted) {
            if (!now.contains(t)) t.setAreaSelection(-1, -1);
        }
        highlighted.clear();
        highlighted.addAll(now);
        placeHandles();
        if (mode != null) mode.invalidateContentRect();
    }

    /** Puts the handles at the selection's ends (hiding those off screen). */
    private void placeHandles() {
        if (handle == 0 || !view.isAttachedToWindow()) return;
        int[] b = bounds();
        boolean ended = false;
        if (b == null || !view.isShown() || b[0] >= texts.size() || b[2] >= texts.size()) {
            if (startHandle != null) {
                ended = startHandle.dismiss() | endHandle.dismiss();
            }
            if (ended) {
                dismissMagnifier();
                reportCurrent();
            }
            return;
        }
        TextBox start = texts.get(b[0]), end = texts.get(b[2]);
        Integer color = start.selectionColor();
        if (startHandle == null) {
            startHandle = new SelectionHandle(view, true, color, this);
            endHandle = new SelectionHandle(view, false, color, this);
            handleColor = color;
        } else if (!java.util.Objects.equals(color, handleColor)) {
            // The handles outlive a selection: the next one's text (another color, the appearance changed) tints them.
            startHandle.tint(color);
            endHandle.tint(color);
            handleColor = color;
        }
        // While a dragged handle has passed the other, each marks the other end.
        SelectionHandle forStart = swapped ? endHandle : startHandle, forEnd = swapped ? startHandle : endHandle;
        Layout layout = start.geometry();
        if (layout == null || !start.isShown()) {
            ended |= forStart.dismiss();
        } else {
            int offset = Math.min(b[1], layout.getText().length());
            start.getLocationInWindow(at);
            forStart.place(at[0] + start.contentX() + layout.getPrimaryHorizontal(offset),
                    at[1] + start.contentY() + layout.getLineBottom(layout.getLineForOffset(offset)));
        }
        layout = end.geometry();
        if (layout == null || !end.isShown()) {
            ended |= forEnd.dismiss();
        } else {
            int offset = Math.min(b[3], layout.getText().length());
            int line = layout.getLineForOffset(offset);
            float x;
            if (line > 0 && offset == layout.getLineStart(line)) {
                // The selection ends at a line break: its handle stays on the line it covers.
                line--;
                x = layout.getLineRight(line);
            } else {
                x = layout.getPrimaryHorizontal(offset);
            }
            end.getLocationInWindow(at);
            forEnd.place(at[0] + end.contentX() + x, at[1] + end.contentY() + layout.getLineBottom(line));
        }
        if (ended && !handleDragging()) {
            dismissMagnifier();
            reportCurrent();
        }
    }

    @Override
    public void handleDown() {
        reportCurrent();
        if (mode != null) mode.hide(android.view.ViewConfiguration.getDefaultActionModeHideDuration());
    }

    @Override
    public void handleMoved(boolean start, float x, float y) {
        int[] before = bounds();
        if (before == null) return;
        boolean moveStart = start != swapped;
        view.getLocationInWindow(at);
        float d = mounter.density;
        // Just above the line's bottom: the line the handle hangs from.
        if (gesture(moveStart ? MOVE_START : MOVE_END, (x - at[0]) / d, (y - at[1]) / d - 2)) tick();
        int[] after = bounds();
        if (after == null) return;
        // The end that stayed is now on the other side: the handles passed.
        boolean passed = moveStart
                ? after[0] == before[2] && after[1] == before[3] && !(after[2] == before[2] && after[3] == before[3])
                : after[2] == before[0] && after[3] == before[1] && !(after[0] == before[0] && after[1] == before[1]);
        if (passed) {
            swapped = !swapped;
            placeHandles();
        }
        magnify(moveStart != passed ? 0 : 1, x - at[0], y - at[1]);
    }

    /** Android's magnifier while an end of the selection is dragged (API 28 and later), as TextView shows it. */
    private android.widget.Magnifier magnifier;

    /**
     * Shows the magnifier over end {@code end} of the selection (0 the start, 1 the end, -1 whichever is
     * nearer the finger) on its line, the finger's {@code x} kept within the line, as TextView's; area
     * coordinates in px.
     */
    private void magnify(int end, float x, float y) {
        if (android.os.Build.VERSION.SDK_INT < 28 || handle == 0 || !view.isAttachedToWindow()) return;
        int[] b = bounds();
        if (b == null) return;
        float best = Float.NaN, cx = 0, cy = 0;
        view.getLocationInWindow(at);
        for (int which = 0; which < 2; which++) {
            if (end >= 0 && which != end) continue;
            int i = b[which * 2], offset = b[which * 2 + 1];
            if (i < 0 || i >= texts.size()) continue;
            TextBox t = texts.get(i);
            Layout layout = t.layout();
            if (layout == null || !t.isShown()) continue;
            offset = Math.min(offset, layout.getText().length());
            int line = layout.getLineForOffset(offset);
            // An end at a line's start is drawn on the line before (`placeHandles`).
            if (which == 1 && line > 0 && offset == layout.getLineStart(line)) line--;
            t.getLocationInWindow(at2);
            float ox = at2[0] - at[0] + t.contentX(), oy = at2[1] - at[1] + t.contentY();
            float lineY = oy + (layout.getLineTop(line) + layout.getLineBottom(line)) / 2f;
            float distance = Math.abs(lineY - y);
            if (!Float.isNaN(best) && distance >= best) continue;
            best = distance;
            cx = Math.max(ox + layout.getLineLeft(line), Math.min(ox + layout.getLineRight(line), x));
            cy = lineY;
        }
        if (Float.isNaN(best)) return;
        if (magnifier == null) {
            magnifier = android.os.Build.VERSION.SDK_INT >= 29
                    ? new android.widget.Magnifier.Builder(view).build()
                    : new android.widget.Magnifier(view);
        }
        magnifier.show(cx, cy);
    }

    private void dismissMagnifier() {
        if (magnifier != null) magnifier.dismiss();
    }

    @Override
    public void handleUp() {
        if (handleDragging()) return;
        dismissMagnifier();
        if (swapped) {
            swapped = false;
            placeHandles();
        }
        if (empty()) clear();
        else {
            reportCurrent();
            showToolbar();
        }
    }

    private boolean selectsAll(int[] b) {
        int last = texts.size() - 1;
        // A document has lines no text shows.
        if (b == null || last < 0 || document != 0) return false;
        Layout layout = texts.get(last).layout();
        return b[0] == 0 && b[1] == 0 && b[2] == last && layout != null && b[3] >= layout.getText().length();
    }

    /**
     * The app's items ({@code contextMenu}) replacing the system's, in their
     * order. A separator starts a new group, but an item with an icon is in
     * {@code textAssist}: the floating toolbar shows the icons of that group
     * alone in its overflow (AOSP's and ColorOS's
     * {@code OverflowPanelViewHelper.shouldShowIcon}). An item there already
     * whose icon has loaded since is replaced: the toolbar measures its items
     * again only for another item, not for one that changed.
     */
    private void addAppItems(android.view.Menu m) {
        int group = 1;
        for (int i = 0; i < appMenu.length; i++) {
            MenuEntry entry = appMenu[i];
            if (entry.id == -1) {
                group++;
                continue;
            }
            // encode.rs's context_menu marks Copy / Select All with -2 / -3.
            if (entry.id == -2 || entry.id == -3) {
                int itemId = entry.id == -2 ? android.R.id.copy : android.R.id.selectAll;
                if (m.findItem(itemId) != null) continue;
                int label = entry.id == -2 ? android.R.string.copy : android.R.string.selectAll;
                android.view.MenuItem item = m.add(group, itemId, 50 + i, label);
                if (entry.label != null && !entry.label.isEmpty()) item.setTitle(entry.label);
                item.setEnabled(entry.enabled);
                continue;
            }
            Images.Image icon = entry.icon == null ? null : icons.get(entry.icon);
            android.view.MenuItem shown = m.findItem(APP_ITEM + i);
            if (shown != null) {
                if (icon == null || shown.getIcon() != null) continue;
                m.removeItem(APP_ITEM + i);
            }
            m.add(icon == null ? group : android.R.id.textAssist, APP_ITEM + i, 50 + i, entry.label)
                    .setEnabled(entry.enabled)
                    .setIcon(icon == null ? null : drawable(icon));
        }
    }

    /** An item's icon, in points: Android's menu icon size. */
    private static final int ICON = 24;

    /**
     * Loads the icons of the app's items, from when a long press selects: they are there as the toolbar opens, and
     * one that takes longer joins it. The toolbar shows them in its overflow; its first row stays words. ColorOS's
     * leaves a gap there for an item without one.
     */
    private void loadIcons() {
        if (appMenu == null) return;
        for (MenuEntry entry : appMenu) {
            String uri = entry.icon;
            if (uri == null || icons.containsKey(uri)) continue;
            Images.Image image = mounter.images.request(uri, Math.round(ICON * mounter.density), 0, (loaded, error) -> {
                if (loaded == null) {
                    android.util.Log.w("nsh", "selection menu icon: " + error);
                    return;
                }
                icons.put(uri, loaded);
                if (mode == null || appMenu == null) return;
                addAppItems(mode.getMenu());
                mode.invalidate();
            });
            if (image != null) icons.put(uri, image);
        }
    }

    /** {@code image} as a menu icon: an SVG is a template in the color of the menu's text, a bitmap keeps its colors. */
    private android.graphics.drawable.Drawable drawable(Images.Image image) {
        if (!(image.content instanceof android.graphics.Bitmap)) return (android.graphics.drawable.Drawable) image.content;
        android.content.Context context = view.getContext();
        android.graphics.drawable.Drawable icon =
                new android.graphics.drawable.BitmapDrawable(context.getResources(), (android.graphics.Bitmap) image.content);
        if (image.vector) {
            // The toolbar is light or dark as the activity's theme is.
            android.app.Activity activity = SystemUi.activity(context);
            android.content.res.TypedArray text = (activity != null ? activity : context)
                    .obtainStyledAttributes(new int[] {android.R.attr.textColorPrimary});
            icon.setTintList(text.getColorStateList(0));
            text.recycle();
        }
        return icon;
    }

    /** Fills a new or open toolbar with the current app or system items. */
    private void fillMenu(android.view.Menu menu) {
        if (appMenu != null) {
            // `contextMenu`: the app's items replace the system's entirely.
            addAppItems(menu);
            return;
        }
        menu.add(android.view.Menu.NONE, android.R.id.copy, 0, android.R.string.copy)
                .setAlphabeticShortcut('c');
        menu.add(android.view.Menu.NONE, android.R.id.selectAll, 1, android.R.string.selectAll)
                .setAlphabeticShortcut('a');
        // The system's own "Share" label (TextView's), as TextBox's toolbar.
        android.content.res.Resources system = android.content.res.Resources.getSystem();
        int share = system.getIdentifier("share", "string", "android");
        if (share != 0) menu.add(android.view.Menu.NONE, android.R.id.shareText, 2, system.getString(share));
        addTextActions(menu);
    }

    private void showToolbar() {
        if (handle == 0 || empty()) return;
        if (appMenu != null && appMenu.length == 0) {
            hideToolbar();
            return;
        }
        if (mode != null) {
            mode.invalidateContentRect();
            mode.hide(0);
            return;
        }
        loadIcons();
        mode = view.startActionMode(new android.view.ActionMode.Callback2() {
            @Override
            public boolean onCreateActionMode(android.view.ActionMode m, android.view.Menu menu) {
                fillMenu(menu);
                return menu.size() > 0;
            }

            @Override
            public boolean onPrepareActionMode(android.view.ActionMode m, android.view.Menu menu) {
                android.view.MenuItem selectAll = menu.findItem(android.R.id.selectAll);
                if (selectAll != null) selectAll.setVisible(!selectsAll(bounds()));
                return true;
            }

            @Override
            public boolean onActionItemClicked(android.view.ActionMode m, android.view.MenuItem item) {
                if (handle == 0) return false;
                int itemId = item.getItemId();
                int menuLength = appMenu == null ? 0 : appMenu.length;
                if (itemId >= APP_ITEM && itemId - APP_ITEM < menuLength) {
                    int chosen = appMenu[itemId - APP_ITEM].id;
                    // The root's `Menu` event, as a menu's item.
                    if (chosen > 0 || chosen < -1) {
                        mounter.eventMap(1, Native.MENU, new String[] {"id"},
                                new Object[] {(double) (chosen & 0xffffffffL)});
                    }
                    clear();
                    return true;
                }
                if (itemId == android.R.id.copy) {
                    String copied = nativeText(handle, SelectableView.this);
                    if (copied != null && !copied.isEmpty()) SystemUi.setClipboard(view.getContext(), copied);
                    clear();
                    return true;
                }
                if (itemId == android.R.id.selectAll) {
                    gesture(SELECT_ALL, 0, 0);
                    m.invalidate();
                    return true;
                }
                if (itemId == android.R.id.shareText) {
                    SystemUi.shareText(view.getContext(), nativeText(handle, SelectableView.this));
                    clear();
                    return true;
                }
                android.content.Intent process = item.getIntent();
                if (process != null && android.content.Intent.ACTION_PROCESS_TEXT.equals(process.getAction())) {
                    android.content.Context context = view.getContext();
                    android.content.Intent send = new android.content.Intent(process)
                            .putExtra(android.content.Intent.EXTRA_PROCESS_TEXT, nativeText(handle, SelectableView.this))
                            .putExtra(android.content.Intent.EXTRA_PROCESS_TEXT_READONLY, true);
                    if (SystemUi.activity(context) == null) {
                        send.addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK);
                    }
                    try {
                        context.startActivity(send);
                    } catch (RuntimeException ignored) {
                        // The app went away, or does not take the text.
                    }
                    clear();
                    return true;
                }
                return false;
            }

            @Override
            public void onDestroyActionMode(android.view.ActionMode m) {
                // Closed by the system (back, a tap elsewhere): the selection goes too.
                if (mode == m) {
                    mode = null;
                    clear();
                }
            }

            @Override
            public void onGetContentRect(android.view.ActionMode m, View v, android.graphics.Rect out) {
                android.graphics.RectF all = selectedBox();
                if (all == null) out.set(0, 0, view.getWidth(), view.getHeight());
                else out.set(Math.round(all.left), Math.round(all.top), Math.round(all.right), Math.round(all.bottom));
            }
        }, android.view.ActionMode.TYPE_FLOATING);
    }

    /**
     * The installed apps' text actions (Translate and the like) after the
     * built-in items, as TextView's. The text is passed read-only.
     */
    private void addTextActions(android.view.Menu menu) {
        android.content.Context context = view.getContext();
        android.content.pm.PackageManager pm = context.getPackageManager();
        android.content.Intent query = new android.content.Intent(android.content.Intent.ACTION_PROCESS_TEXT)
                .setType("text/plain");
        java.util.List<android.content.pm.ResolveInfo> found;
        try {
            found = pm.queryIntentActivities(query, 0);
        } catch (RuntimeException e) {
            return;
        }
        int order = 100;
        for (android.content.pm.ResolveInfo info : found) {
            android.content.pm.ActivityInfo activity = info.activityInfo;
            if (activity == null || !activity.exported) continue;
            if (activity.packageName.equals(context.getPackageName())) continue;
            android.content.Intent intent = new android.content.Intent(query)
                    .setClassName(activity.packageName, activity.name);
            menu.add(android.view.Menu.NONE, android.view.Menu.NONE, order++, info.loadLabel(pm))
                    .setIntent(intent)
                    .setShowAsAction(android.view.MenuItem.SHOW_AS_ACTION_IF_ROOM);
        }
    }
}
