package com.longbridge.nsh;

/**
 * What a key scrolls, as on the desktops and the web
 * ({@code nsh_core::scroll}'s {@code vk_key_move} and {@code key_target}),
 * kept free of Android types for the plain-JDK test. An arrow scrolls by a
 * line, Page Up, Page Down, Space and Shift+Space by most of a page, Home
 * and End to the edges.
 *
 * <p>Android's own scroll views scroll with the keyboard only while the
 * focus is inside them. A page of text has nothing to focus, so no key
 * would ever scroll it ({@link KeyDispatch#scroll}).
 */
final class ScrollKeys {
    private ScrollKeys() {}

    /** A key that scrolls nothing. */
    static final int NONE = 0;
    static final int LINE = 1;
    static final int PAGE = 2;
    static final int EDGE = 3;

    /** Points an arrow scrolls ({@code KEY_LINE}). */
    static final float LINE_POINTS = 40;
    /** The part of the viewport a page key scrolls ({@code KEY_PAGE}). */
    static final float PAGE_PART = 0.875f;

    /** {@code KeyEvent.KEYCODE_SPACE}. */
    static final int SPACE = 62;
    /** {@code KeyEvent.KEYCODE_PAGE_UP}. */
    static final int PAGE_UP = 92;
    /** {@code KeyEvent.KEYCODE_PAGE_DOWN}. */
    static final int PAGE_DOWN = 93;
    /** {@code KeyEvent.KEYCODE_MOVE_HOME}. */
    static final int HOME = 122;
    /** {@code KeyEvent.KEYCODE_MOVE_END}. */
    static final int END = 123;

    /**
     * How far `code` scrolls: {@link #LINE}, {@link #PAGE}, {@link #EDGE}
     * or {@link #NONE}. Control leaves only Home and End, Shift only Space;
     * another combination is a shortcut (`other`: Alt or Meta is held).
     */
    static int move(int code, boolean shift, boolean ctrl, boolean other) {
        if (other || (shift && code != SPACE)) return NONE;
        if (code == HOME || code == END) return EDGE;
        if (ctrl) return NONE;
        if (ArrowEntry.arrow(code)) return LINE;
        return code == SPACE || code == PAGE_UP || code == PAGE_DOWN ? PAGE : NONE;
    }

    /** 1 towards the end, -1 towards the start. */
    static int sign(int code, boolean shift) {
        if (code == SPACE) return shift ? -1 : 1;
        return code == PAGE_UP || code == HOME || code == ArrowEntry.DPAD_UP || code == ArrowEntry.DPAD_LEFT ? -1 : 1;
    }

    /** Whether `code` scrolls sideways. */
    static boolean across(int code) {
        return code == ArrowEntry.DPAD_LEFT || code == ArrowEntry.DPAD_RIGHT;
    }

    /** The offset (px) a `move` towards `sign` from `base` goes to, within 0 and `max`. */
    static int target(int move, int sign, int base, int viewport, int max, float density) {
        if (move == EDGE) return sign < 0 ? 0 : Math.max(0, max);
        float line = LINE_POINTS * density;
        // Whole pixels before the sign: a page back undoes a page forward.
        int by = Math.round(move == LINE ? line : Math.max(viewport * PAGE_PART, line));
        return Math.max(0, Math.min(base + sign * by, max));
    }
}
