package com.longbridge.nsh;

import android.graphics.Rect;
import android.os.SystemClock;
import android.util.SparseArray;
import android.util.SparseBooleanArray;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewParent;

/**
 * The keyboard of one native window: the app's shortcuts, the focused
 * managed view's raw {@code onKeyDown} / {@code onKeyUp}, its mounted
 * {@code captureKeys} rules, and Tab / Shift+Tab focus traversal.
 *
 * <p>{@code NshView} is one window; a {@code ModalHost} dialog is another,
 * with its own focus and its own fallback root node. An {@code EditText} or
 * hosted native view keeps its own keys ({@link Mounter#keyNode} returns
 * `0`), and a {@code captureKeys} rule never reaches it. Decisions are made
 * synchronously on the UI thread from mounted state; a release uses the
 * focus, listeners and capture rules of the moment it arrives.
 *
 * <p>A system key ({@code KeyEvent.isSystem}: Back, Home, volume, media,
 * camera, call) is never captured, not even by {@code captureKeys: "all"}:
 * Android keeps its default. The raw {@code onKeyDown} / {@code onKeyUp}
 * observation is unaffected. A captured key is still observed, with its
 * {@code defaultPrevented} decision; observation and consumption are
 * separate.
 *
 * <p>Back's release may reach the window another way than a key-up down the
 * focus path ({@link BackRelease}): {@code NshView} hands it here
 * ({@link #backKey}, {@link #releaseBack}, {@link #cancelBack}) and it is
 * reported once, before the press goes back: as the listener's real key-up,
 * or, from the back callbacks, which bring none, as a key-up made from the
 * press's down.
 *
 * <p>Tab and Shift+Tab move between the managed stops and inputs in tree
 * order. At the first or last stop they yield to Android's own focus and
 * default handling instead of wrapping, so an app never traps Tab.
 *
 * <p>The Menu key and Shift+F10, when nothing in the app took them, ask
 * the focused managed view for its context menu
 * ({@link Mounter#contextKey}), as on Windows, Linux and the web. Where
 * no view around it listens, Android gets the key.
 *
 * <p>While no view of the app has the focus (the window's own root holds
 * it: at launch, and on the first key after a tap), an unmodified arrow key
 * that nothing in the app took and that Android has nowhere else to take
 * (no view outside the app in its direction, no scroll view around the app
 * scrolling that way) moves the focus to the first stop on screen
 * ({@link ArrowEntry}). From then on Android's own directional navigation
 * moves it. Enter and the D-pad centre keep Android's default.
 *
 * <p>A scroll key that neither the app nor Android took scrolls the page
 * ({@link #scroll}): Android's scroll views take keys only while the focus
 * is inside them.
 *
 * <p>An uncaptured Return or Space down reaches Android's native pressed
 * state. If a repeat or release becomes captured, the native state is
 * cancelled with a `FLAG_CANCELED` up, so no stale press and no click
 * remain.
 */
final class KeyDispatch {
    private final Mounter mounter;
    /** The window's view tree, whose focus is the keyboard's ({@code NshView}'s root or a modal's container). */
    private final View root;
    /** The node a key goes to when nothing in this window has a focus ({@code ROOT_ID} or a modal's id). */
    private final int fallback;
    /**
     * The keys whose press moved the managed focus (Tab, or an arrow into
     * the app) or opened a context menu, by code: their releases are
     * consumed too. Another key pressed meanwhile leaves them be.
     */
    private final SparseBooleanArray taken = new SparseBooleanArray();
    /** A down reached native handling: the view whose pressed state a captured repeat/up must cancel. */
    private final SparseArray<View> nativeDown = new SparseArray<>();
    /** A native press already cancelled while its key stayed held: its real up is cancelled too. */
    private final SparseArray<View> nativeCancelled = new SparseArray<>();
    /** Back's press, whose release may come another way than a key-up here. */
    private final BackRelease back = new BackRelease();
    /** A copy of Back's down (Android reuses the events it dispatches), for its release. */
    private KeyEvent backDown;

    KeyDispatch(Mounter mounter, View root, int fallback) {
        this.mounter = mounter;
        this.root = root;
        this.fallback = fallback;
    }

    boolean dispatchKeyEvent(KeyEvent e) {
        if (mounter.handle() == 0) return false;
        int action = e.getAction();
        if (action == KeyEvent.ACTION_DOWN) {
            if (e.getRepeatCount() == 0) {
                // A fresh press: any lost release state of this code is stale.
                nativeDown.remove(e.getKeyCode());
                nativeCancelled.remove(e.getKeyCode());
                taken.delete(e.getKeyCode());
                if (e.getKeyCode() == KeyEvent.KEYCODE_BACK) {
                    back.press(e.getDownTime());
                    backDown = new KeyEvent(e);
                }
            }
            if (keyEvent(e)) {
                // A repeat or a re-down consumed the key after native
                // handling saw its first down: clear that native press
                // without its click.
                cancelNative(e);
                return true;
            }
            View focus = focus();
            int code = e.getKeyCode();
            if (isTab(e) && mounter.moveFocus(root, focus, !e.isShiftPressed())) {
                taken.put(code, true);
                return true;
            }
            if (asksContextMenu(e) && mounter.keyNode(focus, fallback) > 0) {
                // A held key asks once; its repeats are part of the press.
                if (e.getRepeatCount() > 0 ? taken.get(code) : mounter.contextKey(root, focus, e.getMetaState())) {
                    taken.put(code, true);
                    return true;
                }
            }
            // An arrow with nothing of the app focused that Android has
            // nowhere else to take: its search from the window's root finds
            // nothing, so the focus goes to the first stop on screen,
            // whatever the direction.
            if (ArrowEntry.enters(code, e.hasNoModifiers(), focus == null || focus == root,
                    () -> elsewhere(ArrowEntry.direction(code)))
                    && mounter.enterFocus(root)) {
                taken.put(code, true);
                return true;
            }
            // Not a move (a held arrow's repeat moves the focus Android's
            // way), or a Tab the stops yielded at an end: its release
            // belongs to Android too, not to an earlier move of this press.
            taken.delete(code);
            nativeCancelled.remove(e.getKeyCode());
            if (focus != null && focus != root && mounter.keyNode(focus, fallback) > 1
                    && nativeDown.get(e.getKeyCode()) == null) {
                nativeDown.put(e.getKeyCode(), focus);
            }
            return false;
        }
        if (action == KeyEvent.ACTION_UP) {
            // Back's release may have been reported another way already:
            // with the back callback in effect, Android 15 QPR1 to 16 may
            // still send its key-up, marked cancelled, after `onBackInvoked`
            // or `onBackCancelled`, here or to the unhandled-key listener
            // when that took the down (`backKey`). It is not a second
            // release.
            if (e.getKeyCode() == KeyEvent.KEYCODE_BACK) {
                boolean report = back.up(e.getDownTime());
                if (!back.held()) backDown = null;
                if (!report) return false;
            }
            return release(e);
        }
        return false;
    }

    /** A key-up, real or Back's made from its down: reported and its native press settled. */
    private boolean release(KeyEvent e) {
        boolean consumed = keyEvent(e);
        View cancelled = nativeCancelled.get(e.getKeyCode());
        if (cancelled != null) {
            nativeCancelled.remove(e.getKeyCode());
            cancelNative(cancelled, e);
            return true;
        }
        boolean wasTaken = taken.get(e.getKeyCode());
        taken.delete(e.getKeyCode());
        boolean result = consumed || wasTaken;
        View nativeView = nativeDown.get(e.getKeyCode());
        if (nativeView != null) {
            nativeDown.remove(e.getKeyCode());
            if (result || nativeView != focus()) cancelNative(nativeView, e);
        }
        return result;
    }

    /**
     * A Back event the unhandled-key listener got instead of the views: once
     * it took the press's down, the window hands it the repeats and the
     * release directly. A repeat is reported as any key's, the release (or
     * its cancel) once, as the real key-up, with the modifiers held then.
     */
    void backKey(KeyEvent e) {
        if (e.getKeyCode() != KeyEvent.KEYCODE_BACK) return;
        if (e.getAction() == KeyEvent.ACTION_DOWN) {
            if (e.getRepeatCount() > 0 && back.held()) dispatchKeyEvent(e);
        } else if (e.getAction() == KeyEvent.ACTION_UP) {
            if (!back.take()) return;
            backDown = null;
            if (mounter.handle() != 0) release(e);
        }
    }

    /**
     * Back went up at {@code at} (uptime ms) and the press goes back
     * ({@code onBackInvoked}, which takes the place of the key-up): its
     * release is reported, once, before the app hears the press.
     */
    void releaseBack(long at) {
        endBack(at, false);
    }

    /** Back's press was cancelled ({@code onBackCancelled}): reported as a cancelled key-up, once. */
    void cancelBack() {
        endBack(SystemClock.uptimeMillis(), true);
    }

    /**
     * The callbacks bring no key-up: Back's release is made from its down
     * (its modifiers the down's), at {@code at}.
     */
    private void endBack(long at, boolean cancelled) {
        if (!back.take()) return;
        KeyEvent down = backDown;
        backDown = null;
        if (down == null || mounter.handle() == 0) return;
        int flags = down.getFlags() | (cancelled ? KeyEvent.FLAG_CANCELED : 0);
        release(new KeyEvent(down.getDownTime(), Math.max(at, down.getDownTime()), KeyEvent.ACTION_UP,
                KeyEvent.KEYCODE_BACK, 0, down.getMetaState(), down.getDeviceId(),
                down.getScanCode(), flags, down.getSource()));
    }

    boolean dispatchKeyShortcutEvent(KeyEvent e) {
        if (mounter.handle() == 0 || e.getAction() != KeyEvent.ACTION_DOWN) return false;
        View focus = focus();
        int node = mounter.keyNode(focus, fallback);
        boolean editing = node == 0 || (focus instanceof Box && ((Box) focus).wantsTextInput());
        return Native.keyShortcut(mounter.handle(), e.getKeyCode(), e.getUnicodeChar(0),
                e.getMetaState(), fallback, mounter.control(node), e.getRepeatCount() > 0,
                editing);
    }

    /** The window lost its focus or goes away: no held key has a release here. */
    void focusLost() {
        taken.clear();
        nativeDown.clear();
        nativeCancelled.clear();
        back.reset();
        backDown = null;
    }

    /**
     * A key down that neither the app nor the focused view took, the scroll
     * views around the focus included: scrolls the innermost scroll view in
     * the middle of the window that can move that way ({@link ScrollKeys}),
     * as the desktops and the web do. A field or a hosted native view keeps
     * its keys, also those it does not use. While a view has the focus an
     * arrow moves the focus and Space presses, so both scroll only when
     * none has; an arrow Android takes outside the app stays Android's.
     */
    boolean scroll(KeyEvent e) {
        if (e.getAction() != KeyEvent.ACTION_DOWN || mounter.handle() == 0) return false;
        int code = e.getKeyCode();
        boolean shift = e.isShiftPressed();
        int move = ScrollKeys.move(code, shift, e.isCtrlPressed(), e.isAltPressed() || e.isMetaPressed());
        if (move == ScrollKeys.NONE) return false;
        View focus = focus();
        if (mounter.keyNode(focus, fallback) == 0) return false;
        boolean arrow = move == ScrollKeys.LINE;
        if ((arrow || code == ScrollKeys.SPACE) && focus != null && focus != root) return false;
        if (arrow && elsewhere(ArrowEntry.direction(code))) return false;
        ScrollBox box = scrollable(ScrollKeys.across(code), ScrollKeys.sign(code, shift));
        if (box == null) return false;
        box.keyScroll(move, ScrollKeys.sign(code, shift), ScrollKeys.across(code));
        taken.put(code, true);
        return true;
    }

    /**
     * The innermost scroll view around the middle of the window that a key
     * can move towards `sign`: for a vertical key a vertical one first,
     * then a horizontal one, as a wheel moves those. A dialog's content may
     * leave its window's middle free (a sheet at the bottom): there the one
     * that shows the most.
     */
    private ScrollBox scrollable(boolean across, int sign) {
        ScrollBox other = null;
        View v = TouchTracker.deepest(root, root.getWidth() / 2f, root.getHeight() / 2f);
        while (v != null) {
            if (v instanceof ScrollBox) {
                ScrollBox box = (ScrollBox) v;
                if (box.keyScrolls(sign, across)) {
                    if (box.horizontal() == across) return box;
                    if (!across && other == null) other = box;
                }
            }
            if (v == root) break;
            ViewParent parent = v.getParent();
            v = parent instanceof View ? (View) parent : null;
        }
        return other != null || !ModalHost.isRoot(root) ? other : largest(root, across, sign, null);
    }

    /** The scroll view along the key's axis in `v` that it can move and that shows the most, or `best`. */
    private static ScrollBox largest(View v, boolean across, int sign, ScrollBox best) {
        if (v.getVisibility() != View.VISIBLE) return best;
        if (v instanceof ScrollBox) {
            ScrollBox box = (ScrollBox) v;
            if (box.horizontal() == across && box.keyScrolls(sign, across) && shown(box) > shown(best)) best = box;
        }
        if (v instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) v;
            for (int i = 0; i < group.getChildCount(); i++) best = largest(group.getChildAt(i), across, sign, best);
        }
        return best;
    }

    /** The area (px²) of `view` on screen. */
    private static long shown(View view) {
        Rect rect = new Rect();
        return view != null && view.getGlobalVisibleRect(rect) ? (long) rect.width() * rect.height() : 0;
    }

    private View focus() {
        return root.findFocus();
    }

    /**
     * Whether Android takes an arrow in `direction` ({@code View.FOCUS_*})
     * elsewhere while the window's own root holds the focus: its focus
     * search from there ({@code ViewRootImpl}'s, through the parents'
     * {@code focusSearch}) finds a view outside the app, or a scroll view
     * around it scrolls that way (a host {@code ScrollView}'s
     * {@code arrowScroll}). Only an embedded {@code NshView} has either: a
     * standalone app's and a dialog's root fill their window.
     */
    private boolean elsewhere(int direction) {
        View holder = root.getRootView().findFocus();
        if (holder == null) return false;
        View next = holder.focusSearch(direction);
        if (next != null && next != holder && !inside(next, holder)) return true;
        for (ViewParent p = holder.getParent(); p instanceof View; p = p.getParent()) {
            if (scrolls((View) p, direction)) return true;
        }
        return false;
    }

    /** Whether `view` is inside `ancestor`. */
    private static boolean inside(View view, View ancestor) {
        for (ViewParent p = view.getParent(); p != null; p = p.getParent()) {
            if (p == ancestor) return true;
        }
        return false;
    }

    /** Whether `view` can scroll its content in `direction` ({@code View.FOCUS_*}). */
    private static boolean scrolls(View view, int direction) {
        switch (direction) {
            case View.FOCUS_UP: return view.canScrollVertically(-1);
            case View.FOCUS_DOWN: return view.canScrollVertically(1);
            case View.FOCUS_LEFT: return view.canScrollHorizontally(-1);
            case View.FOCUS_RIGHT: return view.canScrollHorizontally(1);
            default: return false;
        }
    }

    private boolean keyEvent(KeyEvent e) {
        View focus = focus();
        Box textBox = focus instanceof Box && ((Box) focus).wantsTextInput() ? (Box) focus : null;
        // While a listening custom view is composing, every key belongs to the IME.
        if (textBox != null && textBox.isCustomComposing()) {
            return false;
        }
        int node = mounter.keyNode(focus, fallback);
        // An input, hosted native view, or listening custom view is in text:
        // non-in_text shortcuts stay out of its way.
        boolean editing = node == 0 || textBox != null;
        int code = e.getKeyCode(), meta = e.getMetaState();
        int unicode = e.getUnicodeChar(0);
        int text = sourceText(e);
        int scan = e.getScanCode();
        boolean typingOnTextBox = textBox != null
                && !e.isCtrlPressed()
                && !e.isAltPressed()
                && !e.isMetaPressed()
                && text != 0
                && !Character.isISOControl(text);
        if (e.getAction() == KeyEvent.ACTION_UP) {
            // The release uses the current focus, listeners and capture
            // rules, not what its down happened to do. A cancelled release
            // (`FLAG_CANCELED`, `onBackCancelled`) is still reported to
            // listening views with `cancelled: true` while the window holds
            // focus, without newly capturing a default Android already
            // cancelled; a cancelled up arriving after window focus loss
            // only clears held state (`Native.keyReset` already ran).
            boolean cancelled = e.isCanceled();
            boolean raw = !typingOnTextBox && node > 0 && (!cancelled || root.hasWindowFocus())
                    && mounter.keyListens(node, fallback);
            boolean prevented = !cancelled && raw && mounter.keyCaptured(node, fallback, e);
            return Native.keyUp(mounter.handle(), code, unicode, text, meta, scan,
                    e.getEventTime(), node, prevented, cancelled, raw);
        }
        boolean raw = !typingOnTextBox && node > 0 && mounter.keyListens(node, fallback);
        boolean prevented = raw && mounter.keyCaptured(node, fallback, e);
        return Native.keyDown(mounter.handle(), code, unicode, text, meta, scan,
                e.getEventTime(), e.getRepeatCount() > 0, editing, node, fallback,
                mounter.control(node), prevented, raw);
    }

    /** The Menu key or Shift+F10 ({@code nsh_core::input::opens_context_menu}). */
    private static boolean asksContextMenu(KeyEvent e) {
        if (e.isCtrlPressed() || e.isAltPressed() || e.isMetaPressed()) return false;
        return e.getKeyCode() == KeyEvent.KEYCODE_MENU
                || (e.getKeyCode() == KeyEvent.KEYCODE_F10 && e.isShiftPressed());
    }

    /** Plain Tab or Shift+Tab: the app's focus traversal, not Ctrl/Alt/Meta + Tab. */
    private static boolean isTab(KeyEvent e) {
        return e.getKeyCode() == KeyEvent.KEYCODE_TAB
                && !e.isCtrlPressed() && !e.isAltPressed() && !e.isMetaPressed();
    }

    /**
     * The printable character the source reports with its modifiers
     * (Shift, Caps Lock, AltGr or Alt): the raw `key` when there is one. A
     * Control combination reports a control character; its Shift/Caps level
     * is the printable source key.
     */
    private static int sourceText(KeyEvent e) {
        int meta = e.getMetaState();
        int text = e.getUnicodeChar(meta);
        if (text == 0 || Character.isISOControl(text)) {
            // Control/Command produce a control character; Alt and AltGr
            // stay, so a composed source character survives.
            text = e.getUnicodeChar(meta & ~(KeyEvent.META_CTRL_ON | KeyEvent.META_META_ON));
        }
        if (text == 0 || Character.isISOControl(text)) {
            text = e.getUnicodeChar(meta
                    & (KeyEvent.META_SHIFT_ON | KeyEvent.META_CAPS_LOCK_ON));
        }
        return text != 0 ? text : e.getUnicodeChar(0);
    }

    private void cancelNative(KeyEvent e) {
        View view = nativeDown.get(e.getKeyCode());
        if (view != null) {
            nativeDown.remove(e.getKeyCode());
            if (e.getAction() == KeyEvent.ACTION_DOWN) {
                nativeCancelled.put(e.getKeyCode(), view);
            }
            cancelNative(view, e);
        }
    }

    /** Clears a view's native pressed state with a canceled up: no click. */
    private static void cancelNative(View view, KeyEvent e) {
        if (view.getWindowToken() == null) return;
        KeyEvent up = new KeyEvent(e.getDownTime(), e.getEventTime(), KeyEvent.ACTION_UP,
                e.getKeyCode(), 0, e.getMetaState(), e.getDeviceId(), e.getScanCode(),
                e.getFlags() | KeyEvent.FLAG_CANCELED, e.getSource());
        view.dispatchKeyEvent(up);
    }
}
