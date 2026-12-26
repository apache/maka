package com.longbridge.nsh;

import android.app.Activity;
import android.app.Dialog;
import android.content.Context;
import android.content.ContextWrapper;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Rect;
import android.os.Build;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.Looper;
import android.os.SystemClock;
import android.view.Choreographer;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.PixelCopy;
import android.view.View;
import android.view.ViewGroup;
import android.view.Window;
import android.view.WindowManager;
import android.widget.EditText;
import android.widget.TextView;

import java.io.ByteArrayOutputStream;
import java.util.ArrayList;
import java.util.concurrent.Callable;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.FutureTask;
import java.util.concurrent.TimeUnit;

/**
 * The platform's part of `nsh test --target android` (the agent itself is
 * Rust, `agent.rs`): where a node's view is, and what a user's finger and
 * keyboard do there, as `MotionEvent`s and `KeyEvent`s dispatched to the
 * window's views, so they take the path real ones take (scroll views, text
 * fields, gesture detectors). The agent calls from a thread of its own;
 * each call does its work on the main thread and returns when it is done.
 * Coordinates are pixels from the window's top left.
 */
final class TestAgent {
    private TestAgent() {}

    private static final Handler MAIN = new Handler(Looper.getMainLooper());

    /** The dialog the app shows now, for answering it. */
    static Dialog shownDialog;

    /** `call` on the main thread, waited for (10 s at most); null on failure. */
    private static <T> T onMain(Callable<T> call) {
        FutureTask<T> task = new FutureTask<>(call);
        MAIN.post(task);
        try {
            return task.get(10, TimeUnit.SECONDS);
        } catch (Exception e) {
            android.util.Log.w("nsh", "test agent: " + e);
            return null;
        }
    }

    /** The view of node `id`'s bounds in the window: x, y, width, height; null when it does not show. */
    static float[] bounds(NshView host, int id) {
        return onMain(() -> {
            View v = host.mounter().views.get(id);
            if (v == null || !v.isShown()) return null;
            int[] at = new int[2];
            v.getLocationInWindow(at);
            return new float[] {at[0], at[1], v.getWidth(), v.getHeight()};
        });
    }

    /** The scroll view's room left, right, up and down (px); null for another kind of view. */
    static float[] scrollRoom(NshView host, int id) {
        return onMain(() -> {
            View v = host.mounter().views.get(id);
            return v instanceof ScrollBox ? ((ScrollBox) v).scrollRoom() : null;
        });
    }

    /**
     * Where the characters {@code start}..{@code end} (UTF-16 units) of
     * text view {@code id} are on their first line, in the window: x, y,
     * width, height; null when it does not show.
     */
    static float[] textBounds(NshView host, int id, int start, int end) {
        return onMain(() -> {
            View v = host.mounter().views.get(id);
            if (!(v instanceof TextBox) || !v.isShown()) return null;
            TextBox text = (TextBox) v;
            android.text.Layout layout = text.layout();
            if (layout == null) return null;
            // The box of the characters on their first line: the first one (empty
            // for an empty range, or one past the text).
            float[] boxes = TextLayouts.rangeRects(layout, start, end, 1f);
            if (boxes.length < 4) return null;
            int[] at = new int[2];
            v.getLocationInWindow(at);
            return new float[] {
                at[0] + text.contentX() + boxes[0],
                at[1] + text.contentY() + boxes[1],
                boxes[2],
                boxes[3],
            };
        });
    }

    /** The window's content size: width, height. */
    static float[] viewport(NshView host) {
        return onMain(() -> {
            View root = host.getRootView();
            return new float[] {root.getWidth(), root.getHeight()};
        });
    }

    /** The time the finger went down, for the events of one gesture. */
    private static long downTime;
    /** The window that received the current finger's down. */
    private static View touchTarget;

    /** One finger's `action` (`MotionEvent.ACTION_*`) at `x`, `y` in the window. */
    static void touch(NshView host, int action, float x, float y) {
        onMain(() -> {
            long now = SystemClock.uptimeMillis();
            if (action == MotionEvent.ACTION_DOWN) {
                downTime = now;
                touchTarget = target(host);
            }
            View root = touchTarget != null ? touchTarget : target(host);
            MotionEvent e = MotionEvent.obtain(downTime, now, action, x, y, 0);
            e.setSource(android.view.InputDevice.SOURCE_TOUCHSCREEN);
            root.dispatchTouchEvent(e);
            e.recycle();
            if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) touchTarget = null;
            return null;
        });
    }

    /** The window the mouse hovers ({@link #hover}), null before it moved. */
    private static View hovered;

    /**
     * The mouse moved to {@code x}, {@code y} in the window, with no button down: a mouse's hover
     * events, as a tablet's or a Chromebook's mouse sends them. Into a window it was not over: an
     * exit from the one it left, then an enter; within one: a move.
     */
    static void hover(NshView host, float x, float y) {
        onMain(() -> {
            View window = target(host);
            if (window != hovered) {
                if (hovered != null) hoverEvent(hovered, MotionEvent.ACTION_HOVER_EXIT, x, y);
                hovered = window;
                hoverEvent(window, MotionEvent.ACTION_HOVER_ENTER, x, y);
            }
            hoverEvent(window, MotionEvent.ACTION_HOVER_MOVE, x, y);
            return null;
        });
    }

    /**
     * The mouse's secondary button pressed and released at {@code x}, {@code y} in the window, as a mouse reports
     * it: the press ends a hover (an exit), the button comes with the down, and the mouse hovers again after the
     * up.
     */
    static void rightClick(NshView host, float x, float y) {
        onMain(() -> {
            View window = target(host);
            if (hovered == window) hoverEvent(window, MotionEvent.ACTION_HOVER_EXIT, x, y);
            long down = SystemClock.uptimeMillis();
            MotionEvent e = mouseEvent(down, MotionEvent.ACTION_DOWN, x, y, MotionEvent.BUTTON_SECONDARY);
            window.dispatchTouchEvent(e);
            e.recycle();
            e = mouseEvent(down, MotionEvent.ACTION_UP, x, y, 0);
            window.dispatchTouchEvent(e);
            e.recycle();
            hovered = window;
            hoverEvent(window, MotionEvent.ACTION_HOVER_ENTER, x, y);
            hoverEvent(window, MotionEvent.ACTION_HOVER_MOVE, x, y);
            return null;
        });
    }

    /**
     * The mouse's wheel turned over {@code x}, {@code y} in the window so that a scroll view moves by {@code dx},
     * {@code dy} pixels toward its end: the notches Android's scroll views turn into that distance.
     */
    static void wheel(NshView host, float x, float y, float dx, float dy) {
        onMain(() -> {
            View window = target(host);
            android.view.ViewConfiguration c = android.view.ViewConfiguration.get(host.getContext());
            MotionEvent.PointerCoords at = new MotionEvent.PointerCoords();
            at.x = x;
            at.y = y;
            at.setAxisValue(MotionEvent.AXIS_HSCROLL, dx / c.getScaledHorizontalScrollFactor());
            at.setAxisValue(MotionEvent.AXIS_VSCROLL, -dy / c.getScaledVerticalScrollFactor());
            long now = SystemClock.uptimeMillis();
            MotionEvent e = mouseEvent(now, MotionEvent.ACTION_SCROLL, at, 0);
            window.dispatchGenericMotionEvent(e);
            e.recycle();
            return null;
        });
    }

    private static void hoverEvent(View window, int action, float x, float y) {
        MotionEvent e = mouseEvent(SystemClock.uptimeMillis(), action, x, y, 0);
        window.dispatchGenericMotionEvent(e);
        e.recycle();
    }

    /**
     * A mouse's {@code action} at {@code x}, {@code y} with {@code buttons} down ({@code MotionEvent.BUTTON_*}), of
     * the gesture that went down at {@code down}.
     */
    private static MotionEvent mouseEvent(long down, int action, float x, float y, int buttons) {
        MotionEvent.PointerCoords at = new MotionEvent.PointerCoords();
        at.x = x;
        at.y = y;
        at.pressure = buttons != 0 ? 1 : 0;
        return mouseEvent(down, action, at, buttons);
    }

    private static MotionEvent mouseEvent(long down, int action, MotionEvent.PointerCoords at, int buttons) {
        MotionEvent.PointerProperties pointer = new MotionEvent.PointerProperties();
        // The first pointer's id: the default, -1, is none, which a VelocityTracker refuses.
        pointer.id = 0;
        pointer.toolType = MotionEvent.TOOL_TYPE_MOUSE;
        return MotionEvent.obtain(down, SystemClock.uptimeMillis(), action, 1, new MotionEvent.PointerProperties[] {pointer},
                new MotionEvent.PointerCoords[] {at}, 0, buttons, 1, 1, 0, 0,
                android.view.InputDevice.SOURCE_MOUSE, 0);
    }

    /**
     * A finger's drag along ({@code xs}, {@code ys}): down at the first
     * point, a move to each next one a frame ({@code frameMs}) apart, up at
     * the last; scheduled on the UI thread as the display paces real ones.
     * Each event carries the time it is due, as a touchscreen stamps its
     * samples: a busy UI thread takes them late and close together, and
     * the velocity the views compute (a scroll view's fling) still follows
     * the finger. Returns when it is done.
     */
    static void drag(NshView host, float[] xs, float[] ys, int frameMs) {
        java.util.concurrent.CountDownLatch done = new java.util.concurrent.CountDownLatch(1);
        MAIN.post(() -> {
            long start = SystemClock.uptimeMillis();
            View window = target(host);
            int last = xs.length - 1;
            for (int i = 0; i <= last; i++) {
                final int at = i;
                final long due = start + (long) at * frameMs;
                MAIN.postAtTime(() -> {
                    int action = at == 0 ? MotionEvent.ACTION_DOWN
                            : at == last ? MotionEvent.ACTION_UP : MotionEvent.ACTION_MOVE;
                    MotionEvent e = MotionEvent.obtain(start, due, action, xs[at], ys[at], 0);
                    e.setSource(android.view.InputDevice.SOURCE_TOUCHSCREEN);
                    window.dispatchTouchEvent(e);
                    e.recycle();
                    if (at == last) done.countDown();
                }, due);
            }
        });
        try {
            done.await(30, TimeUnit.SECONDS);
        } catch (InterruptedException ignored) {
            Thread.currentThread().interrupt();
        }
    }

    /**
     * Where touches go: the system dialog shown over the app, else the
     * app's topmost `Dialog` (a window of its own), else the app's window.
     */
    private static View target(NshView host) {
        Dialog d = shownDialog;
        if (d != null && d.isShowing() && d.getWindow() != null) return d.getWindow().getDecorView();
        View modal = host.mounter().topModalWindow();
        return modal != null ? modal : host.getRootView();
    }

    /**
     * The focused view keys go to: in the topmost window (a field in a
     * `<modal>` has its focus in the dialog's window), else in the app's.
     */
    private static View focused(NshView host) {
        View focus = target(host).findFocus();
        return focus != null ? focus : host.getRootView().findFocus();
    }

    /** Types `text` into the focused field, key by key where keys type it. */
    static void type(NshView host, String text) {
        onMain(() -> {
            View focus = focused(host);
            if (focus == null) return null;
            KeyEvent[] keys = KeyCharacterMap.load(KeyCharacterMap.VIRTUAL_KEYBOARD).getEvents(text.toCharArray());
            if (keys != null) {
                for (KeyEvent k : keys) focus.dispatchKeyEvent(k);
            } else if (focus instanceof EditText) {
                // No key types it (an input method's text): committed as
                // the input method commits it.
                android.view.inputmethod.InputConnection ic =
                        focus.onCreateInputConnection(new android.view.inputmethod.EditorInfo());
                if (ic != null) ic.commitText(text, 1);
            }
            return null;
        });
    }

    /**
     * An input method composes {@code text} in the focused input, as a keyboard's composing text, through an input
     * connection of the input's own (`setComposingText`); an empty {@code text} ends the composition with nothing
     * committed.
     */
    static void compose(NshView host, String text) {
        onMain(() -> {
            View focus = focused(host);
            if (!(focus instanceof EditText)) return null;
            android.view.inputmethod.InputConnection ic =
                    focus.onCreateInputConnection(new android.view.inputmethod.EditorInfo());
            if (ic == null) return null;
            ic.setComposingText(text, 1);
            if (text.isEmpty()) ic.finishComposingText();
            return null;
        });
    }

    /** Presses the key `code` (`KeyEvent.KEYCODE_*`) with `meta` (`KeyEvent.META_*`). */
    static void key(NshView host, int code, int meta) {
        onMain(() -> {
            // The window's root hands the key down the focus path, as the
            // input stage does, so NshView / the modal's key dispatch sees it.
            View to = target(host);
            leaveTouchMode(host, to);
            long now = SystemClock.uptimeMillis();
            KeyEvent down = new KeyEvent(now, now, KeyEvent.ACTION_DOWN, code, 0, meta);
            // With Ctrl, a shortcut first, as the window's input stage
            // (ViewRootImpl) offers it: Ctrl+A selects all in a text field.
            if ((meta & KeyEvent.META_CTRL_ON) == 0 || !to.dispatchKeyShortcutEvent(down)) {
                to.dispatchKeyEvent(down);
            }
            to.dispatchKeyEvent(new KeyEvent(now, now, KeyEvent.ACTION_UP, code, 0, meta));
            return null;
        });
    }

    /**
     * A hardware key leaves touch mode before it is dispatched: the window's input stage
     * (ViewRootImpl) does, and a view that holds the keyboard focus only out of touch mode (NshView's,
     * {@code focusForKeyboard}) takes it then. A key handed to the window's root as a step skips that
     * stage, so after a touch (the device's touch mode is global, and any real touch sets it) it would
     * reach no view. Leaves it the public way: the focused view keeps the focus, and with none the
     * surface's view (or the modal's window) takes it, as on leaving touch mode.
     */
    private static void leaveTouchMode(NshView host, View window) {
        if (!window.isInTouchMode()) return;
        View focus = window.findFocus();
        View to = focus != null ? focus : window == host.getRootView() ? host : window;
        to.requestFocusFromTouch();
    }

    /**
     * Presses the key `code` (`KeyEvent.KEYCODE_*`) with `meta` (`KeyEvent.META_*`) on a hardware
     * keyboard: the window's view hierarchy gets it from its root, as the window's input stage
     * (ViewRootImpl) hands it over after the input method: with Control as a shortcut first.
     */
    static void pressKeys(NshView host, int code, int meta) {
        onMain(() -> {
            View window = target(host);
            leaveTouchMode(host, window);
            long now = SystemClock.uptimeMillis();
            KeyEvent down = new KeyEvent(now, now, KeyEvent.ACTION_DOWN, code, 0, meta,
                    KeyCharacterMap.VIRTUAL_KEYBOARD, 0, 0, android.view.InputDevice.SOURCE_KEYBOARD);
            if ((meta & KeyEvent.META_CTRL_ON) == 0 || !window.dispatchKeyShortcutEvent(down)) {
                window.dispatchKeyEvent(down);
            }
            window.dispatchKeyEvent(KeyEvent.changeAction(down, KeyEvent.ACTION_UP));
            return null;
        });
    }

    /**
     * The focused input a paste goes to: its node id, whether it listens to
     * `onPaste` (1 or 0) and whether a paste inserts its text
     * (`pasteBehavior`, 1 or 0); null when no input has the focus.
     */
    static int[] pasteTarget(NshView host) {
        return onMain(() -> {
            InputBox input = host.mounter().focusedInput();
            if (input == null) return null;
            return new int[] {
                input.id,
                host.mounter().wants(input.id, Native.PASTE) ? 1 : 0,
                input.pasteInserts ? 1 : 0,
            };
        });
    }

    /**
     * Inserts a paste's {@code text} into input {@code id} in place of its
     * selection, as the field's paste does; false when it is no input.
     */
    static boolean insertPaste(NshView host, int id, String text) {
        Boolean done = onMain(() -> {
            View v = host.mounter().views.get(id);
            if (!(v instanceof InputBox)) return false;
            EditText edit = ((InputBox) v).edit;
            android.text.Editable content = edit.getText();
            int start = Math.max(0, Math.min(edit.getSelectionStart(), edit.getSelectionEnd()));
            int end = Math.max(0, Math.max(edit.getSelectionStart(), edit.getSelectionEnd()));
            int before = content.length();
            content.replace(start, end, text);
            // The caret after the pasted text, as the field's own paste leaves it.
            edit.setSelection(Math.max(start, Math.min(content.length(), end + content.length() - before)));
            return true;
        });
        return done != null && done;
    }

    /**
     * Drops local files ({@code file:} URLs) at ({@code x}, {@code y}) of the
     * window, as another app's drag does: the destination there (one that
     * listens to `onFileDrop`) hears the drag enter, the drop and the leave.
     * False when no view there takes a drop.
     */
    static boolean dropFiles(NshView host, float x, float y, String[] uris) {
        Boolean done = onMain(() -> {
            Mounter mounter = host.mounter();
            // The window's pixels, as the agent's; the drop's in the view's.
            int[] origin = new int[2];
            host.getLocationInWindow(origin);
            float vx = x - origin[0], vy = y - origin[1];
            int id = FileDrops.targetAt(mounter, host, vx, vy);
            if (id == 0) return false;
            if (mounter.wants(id, Native.FILE_DRAG_ENTER)) {
                mounter.fileDrop(id, Native.FILE_DRAG_ENTER, new String[0], 0, 0);
            }
            mounter.fileDrop(id, Native.FILE_DROP, uris, vx, vy);
            if (mounter.wants(id, Native.FILE_DRAG_LEAVE)) mounter.event(id, Native.FILE_DRAG_LEAVE);
            return true;
        });
        return done != null && done;
    }

    /** The text input `id` holds; null when it is no input. */
    static String inputText(NshView host, int id) {
        return onMain(() -> {
            View v = host.mounter().views.get(id);
            return v instanceof InputBox ? ((InputBox) v).edit.getText().toString() : null;
        });
    }

    /** The system's back: what the back button or gesture does. */
    @SuppressWarnings("deprecation")
    static boolean back(NshView host) {
        Boolean done = onMain(() -> {
            Dialog d = shownDialog;
            if (d != null && d.isShowing()) {
                d.onBackPressed();
                return true;
            }
            Activity a = SystemUi.activity(host.getContext());
            if (a == null) return false;
            a.onBackPressed();
            return true;
        });
        return done != null && done;
    }

    /**
     * Where to tap to answer the dialog shown: the middle of its button
     * titled `button` (window pixels of the dialog's window), or null
     * when it has none.
     */
    static float[] dialogPoint(String button) {
        return onMain(() -> {
            Dialog d = shownDialog;
            if (d == null || !d.isShowing() || d.getWindow() == null) return null;
            View found = find(d.getWindow().getDecorView(), button);
            if (found == null) return null;
            int[] at = new int[2];
            found.getLocationInWindow(at);
            return new float[] {at[0] + found.getWidth() / 2f, at[1] + found.getHeight() / 2f};
        });
    }

    /**
     * The bounds in the window (x, y, width, height) of the control a native
     * component draws for the app ({@link Mounter#componentControl}), by the
     * {@code testID} of the view it is in ({@code label} null) or its label;
     * null when none shows.
     */
    static float[] systemControl(NshView host, String testId, String label) {
        return onMain(() -> {
            View v = host.mounter().componentControl(testId, label);
            if (v == null) return null;
            int[] at = new int[2];
            v.getLocationInWindow(at);
            return new float[] {at[0], at[1], v.getWidth(), v.getHeight()};
        });
    }

    /** Whether a system menu shows ({@link SystemMenus}: a `MenuButton`'s, a `ContextMenu`'s). */
    static boolean menuOpen() {
        Boolean open = onMain(() -> SystemMenus.open != null);
        return open != null && open;
    }

    /**
     * The middle of the open menu's row labelled {@code label}, in the
     * menu's window (pixels); null when no menu is open or it shows no such
     * row.
     */
    static float[] menuItemPoint(String label) {
        return onMain(() -> {
            SystemMenus.Popup menu = SystemMenus.open;
            View row = menu == null ? null : menu.row(label);
            // A submenu's rows are new: where they are once they are laid out.
            if (row == null || !row.isShown() || !row.isLaidOut() || row.isLayoutRequested()) return null;
            int[] at = new int[2];
            row.getLocationInWindow(at);
            return new float[] {at[0] + row.getWidth() / 2f, at[1] + row.getHeight() / 2f};
        });
    }

    /** Whether choosing the open menu's row labelled {@code label} leaves the menu open. */
    static boolean menuKeepsOpen(String label) {
        Boolean keeps = onMain(() -> SystemMenus.open != null && SystemMenus.open.keepsOpen(label));
        return keeps != null && keeps;
    }

    /** The labels of the open menu's rows; empty when none is open. */
    static String[] menuLabels() {
        String[] labels = onMain(() -> {
            SystemMenus.Popup menu = SystemMenus.open;
            return menu == null ? new String[0] : menu.labels().toArray(new String[0]);
        });
        return labels != null ? labels : new String[0];
    }

    /**
     * One finger's {@code action} at {@code x}, {@code y} in the open menu's
     * window, as the menu's window gets a real one; false when no menu is
     * open.
     */
    static boolean menuTouch(int action, float x, float y) {
        Boolean done = onMain(() -> {
            SystemMenus.Popup menu = SystemMenus.open;
            if (menu == null) return false;
            long now = SystemClock.uptimeMillis();
            if (action == MotionEvent.ACTION_DOWN) downTime = now;
            MotionEvent e = MotionEvent.obtain(downTime, now, action, x, y, 0);
            e.setSource(android.view.InputDevice.SOURCE_TOUCHSCREEN);
            menu.windowRoot().dispatchTouchEvent(e);
            e.recycle();
            return true;
        });
        return done != null && done;
    }

    /** Closes the open menu as the system's back does; false when none is open. */
    static boolean closeMenu() {
        Boolean done = onMain(() -> {
            SystemMenus.Popup menu = SystemMenus.open;
            if (menu == null) return false;
            View root = menu.windowRoot();
            long now = SystemClock.uptimeMillis();
            KeyEvent down = new KeyEvent(now, now, KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_BACK, 0);
            root.dispatchKeyEvent(down);
            root.dispatchKeyEvent(KeyEvent.changeAction(down, KeyEvent.ACTION_UP));
            return true;
        });
        return done != null && done;
    }

    private static View find(View v, String text) {
        if (v instanceof TextView && v.isShown() && text.contentEquals(((TextView) v).getText())) {
            // A list item's text, or a button's.
            return v;
        }
        if (v instanceof ViewGroup) {
            ViewGroup g = (ViewGroup) v;
            for (int i = 0; i < g.getChildCount(); i++) {
                View f = find(g.getChildAt(i), text);
                if (f != null) return f;
            }
        }
        return null;
    }

    /** What moved last time {@link #animating} looked. */
    private static long lastSignature;

    /**
     * Whether something moves: a view's place, offset, scroll position or
     * opacity changed since the last look (a screen sliding in, a dialog
     * fading, a list gliding after a fling), whatever animates it, or a
     * scroll view drew (its overscroll stretch relaxing).
     */
    static boolean animating(NshView host) {
        Boolean moving = onMain(() -> {
            long sig = signature(host.getRootView());
            for (Window over : overWindows(host)) sig = sig * 31 + signature(over.getDecorView());
            boolean changed = sig != lastSignature;
            lastSignature = sig;
            return changed;
        });
        return moving != null && moving;
    }

    private static long signature(View v) {
        if (v.getVisibility() != View.VISIBLE) return 0;
        long h = v.getLeft();
        h = h * 31 + v.getTop();
        h = h * 31 + Float.floatToIntBits(v.getTranslationX());
        h = h * 31 + Float.floatToIntBits(v.getTranslationY());
        h = h * 31 + Float.floatToIntBits(v.getAlpha());
        h = h * 31 + Float.floatToIntBits(v.getScaleX());
        h = h * 31 + v.getScrollX();
        h = h * 31 + v.getScrollY();
        if (v instanceof ScrollBox) h = h * 31 + ((ScrollBox) v).frames;
        if (v instanceof ViewGroup) {
            ViewGroup g = (ViewGroup) v;
            for (int i = 0; i < g.getChildCount(); i++) h = h * 31 + signature(g.getChildAt(i));
        }
        return h;
    }

    /** The thread PixelCopy reports on: never the main thread, which may be the one waiting. */
    private static Handler copier;

    private static synchronized Handler copier() {
        if (copier == null) {
            HandlerThread t = new HandlerThread("nsh-pixel-copy");
            t.start();
            copier = new Handler(t.getLooper());
        }
        return copier;
    }

    /** A window over the app's: a `<modal>`'s dialog or the system alert. */
    private static final class Layer {
        Window window;
        /** Its decor view's rect in its own window. */
        Rect rect;
        /** Where it is from the app window's root view. */
        int x, y;
        /** The dim the compositor puts under it (`FLAG_DIM_BEHIND`), 0 for none. */
        float dim;
    }

    /** What a screenshot copies, gathered on the main thread. */
    private static final class Shot {
        View root;
        Window window;
        Rect rootRect;
        /** Bottom to top: the shown modals in their order, then the system alert. */
        final ArrayList<Layer> layers = new ArrayList<>();
    }

    /**
     * The windows over the app's, bottom to top: every `<modal>` shown (a
     * dialog window of its own: `Dialog`, sheets, ...), then the system alert.
     */
    private static ArrayList<Window> overWindows(NshView host) {
        ArrayList<Window> windows = new ArrayList<>(host.mounter().modalWindows());
        Dialog d = shownDialog;
        if (d != null && d.isShowing() && d.getWindow() != null) windows.add(d.getWindow());
        return windows;
    }

    /**
     * A picture of the window and the windows over it (the modals', the
     * system alert's), as a PNG: what the compositor shows, each window
     * copied from its surface with {@link PixelCopy}, so it holds what only
     * the GPU draws (texture views, `RenderEffect` filters, the backdrop's
     * blur, hardware layers). A window whose surface cannot be copied is
     * drawn into the bitmap instead.
     */
    static byte[] screenshot(NshView host) {
        CountDownLatch[] drawn = new CountDownLatch[1];
        Shot shot = onMain(() -> {
            View root = host.getRootView();
            if (root.getWidth() == 0 || root.getHeight() == 0) return null;
            Shot s = new Shot();
            s.root = root;
            Window w = windowOf(host.getContext());
            if (w != null && w.peekDecorView() == root) {
                s.window = w;
                int[] at = new int[2];
                root.getLocationInWindow(at);
                s.rootRect = new Rect(at[0], at[1], at[0] + root.getWidth(), at[1] + root.getHeight());
            }
            int[] rootAt = new int[2];
            root.getLocationOnScreen(rootAt);
            for (Window over : overWindows(host)) {
                View dv = over.getDecorView();
                if (dv.getWidth() == 0 || dv.getHeight() == 0) continue;
                Layer l = new Layer();
                l.window = over;
                l.rect = new Rect(0, 0, dv.getWidth(), dv.getHeight());
                int[] at = new int[2];
                dv.getLocationOnScreen(at);
                l.x = at[0] - rootAt[0];
                l.y = at[1] - rootAt[1];
                WindowManager.LayoutParams a = over.getAttributes();
                if ((a.flags & WindowManager.LayoutParams.FLAG_DIM_BEHIND) != 0) l.dim = a.dimAmount;
                s.layers.add(l);
            }
            // PixelCopy copies the last frame a window drew: each draws one with what is there now.
            drawn[0] = new CountDownLatch(1 + s.layers.size());
            root.invalidate();
            awaitFrame(root, drawn[0]);
            for (Layer l : s.layers) {
                View dv = l.window.getDecorView();
                dv.invalidate();
                awaitFrame(dv, drawn[0]);
            }
            return s;
        });
        if (shot == null) return null;
        try {
            drawn[0].await(1, TimeUnit.SECONDS);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
        Bitmap b = shot.window == null ? null : copy(shot.window, shot.rootRect);
        if (b == null) return drawViews(host, shot.root);
        Canvas c = new Canvas(b);
        for (Layer l : shot.layers) {
            // The dim under a window is the compositor's, a layer between it and the ones below.
            if (l.dim > 0) c.drawColor(Color.argb(Math.round(l.dim * 255), 0, 0, 0));
            Bitmap over = copy(l.window, l.rect);
            if (over != null) {
                c.drawBitmap(over, l.x, l.y, null);
                over.recycle();
            } else {
                onMain(() -> {
                    c.save();
                    c.translate(l.x, l.y);
                    l.window.getDecorView().draw(c);
                    c.restore();
                    return true;
                });
            }
        }
        return png(b);
    }

    /** Counts {@code drawn} down once the window of {@code root} has drawn its next frame (main thread). */
    private static void awaitFrame(View root, CountDownLatch drawn) {
        if (Build.VERSION.SDK_INT >= 29) {
            root.getViewTreeObserver().registerFrameCommitCallback(drawn::countDown);
        } else {
            // The frame after the next one: the next one draws, the one after is past it.
            Choreographer ch = Choreographer.getInstance();
            ch.postFrameCallback(t -> ch.postFrameCallback(t2 -> MAIN.post(drawn::countDown)));
        }
    }

    /** {@code rect} (window coordinates) of {@code window}'s surface; null when it cannot be copied. */
    private static Bitmap copy(Window window, Rect rect) {
        Bitmap b = Bitmap.createBitmap(rect.width(), rect.height(), Bitmap.Config.ARGB_8888);
        CountDownLatch done = new CountDownLatch(1);
        int[] result = {PixelCopy.ERROR_UNKNOWN};
        Boolean asked = onMain(() -> {
            PixelCopy.request(window, rect, b, r -> {
                result[0] = r;
                done.countDown();
            }, copier());
            return true;
        });
        boolean finished = false;
        if (asked != null) {
            try {
                finished = done.await(2, TimeUnit.SECONDS);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
        }
        if (finished && result[0] == PixelCopy.SUCCESS) return b;
        android.util.Log.w("nsh", "test agent: PixelCopy failed (" + (finished ? result[0] : "timed out") + "), drawing the views instead");
        if (finished) b.recycle();
        return null;
    }

    /** The window's views and those of the windows over it drawn into a bitmap, as a PNG. */
    private static byte[] drawViews(NshView host, View root) {
        Bitmap b = onMain(() -> {
            if (root.getWidth() == 0 || root.getHeight() == 0) return null;
            Bitmap bitmap = Bitmap.createBitmap(root.getWidth(), root.getHeight(), Bitmap.Config.ARGB_8888);
            Canvas c = new Canvas(bitmap);
            root.draw(c);
            int[] rootAt = new int[2];
            root.getLocationOnScreen(rootAt);
            for (Window over : overWindows(host)) {
                View dv = over.getDecorView();
                WindowManager.LayoutParams a = over.getAttributes();
                if ((a.flags & WindowManager.LayoutParams.FLAG_DIM_BEHIND) != 0 && a.dimAmount > 0) {
                    c.drawColor(Color.argb(Math.round(a.dimAmount * 255), 0, 0, 0));
                }
                int[] at = new int[2];
                dv.getLocationOnScreen(at);
                c.save();
                c.translate(at[0] - rootAt[0], at[1] - rootAt[1]);
                dv.draw(c);
                c.restore();
            }
            return bitmap;
        });
        return b == null ? null : png(b);
    }

    private static byte[] png(Bitmap b) {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        b.compress(Bitmap.CompressFormat.PNG, 100, out);
        b.recycle();
        return out.toByteArray();
    }

    /** The activity's window {@code context} belongs to; null outside one. */
    private static Window windowOf(Context context) {
        while (context instanceof ContextWrapper) {
            if (context instanceof Activity) return ((Activity) context).getWindow();
            context = ((ContextWrapper) context).getBaseContext();
        }
        return null;
    }
}
