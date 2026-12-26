package com.longbridge.nsh;

import android.view.KeyCharacterMap;
import android.view.KeyEvent;

/** The US layout's keys, for the keys {@link WebBox#sendInput} presses. */
final class WebKeys {
    private WebKeys() {}

    /**
     * The down of the key that types {@code c} on {@code layout} (Android's virtual keyboard, a US layout), alone or
     * with Shift; null when no key does. A character only Alt types there ({@code ç}) has no key on a US keyboard.
     */
    static KeyEvent typing(KeyCharacterMap layout, int c) {
        if (c > Character.MAX_VALUE) return null;
        KeyEvent[] events = layout.getEvents(new char[] {(char) c});
        if (events == null) return null;
        KeyEvent key = null;
        for (KeyEvent e : events) {
            if (e.getAction() != KeyEvent.ACTION_DOWN || KeyEvent.isModifierKey(e.getKeyCode())) continue;
            // Two keys (a dead accent, then its letter) are no key of their own.
            if (key != null || e.isAltPressed() || scanCode(e.getKeyCode()) == 0) return null;
            key = e;
        }
        return key;
    }

    /** The scan codes of A to Z. */
    private static final int[] LETTERS = {
        30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45, 21, 44,
    };

    /** The Linux scan code ({@code KEY_*} of input-event-codes.h) of {@code code} on a US keyboard, 0 for others. */
    static int scanCode(int code) {
        if (code >= KeyEvent.KEYCODE_A && code <= KeyEvent.KEYCODE_Z) return LETTERS[code - KeyEvent.KEYCODE_A];
        // KEY_1 is 2 ... KEY_9 is 10, KEY_0 11.
        if (code == KeyEvent.KEYCODE_0) return 11;
        if (code > KeyEvent.KEYCODE_0 && code <= KeyEvent.KEYCODE_9) return code - KeyEvent.KEYCODE_0 + 1;
        switch (code) {
            case KeyEvent.KEYCODE_ESCAPE: return 1;
            case KeyEvent.KEYCODE_MINUS: return 12;
            case KeyEvent.KEYCODE_EQUALS: return 13;
            case KeyEvent.KEYCODE_DEL: return 14;
            case KeyEvent.KEYCODE_TAB: return 15;
            case KeyEvent.KEYCODE_LEFT_BRACKET: return 26;
            case KeyEvent.KEYCODE_RIGHT_BRACKET: return 27;
            case KeyEvent.KEYCODE_ENTER: return 28;
            case KeyEvent.KEYCODE_SEMICOLON: return 39;
            case KeyEvent.KEYCODE_APOSTROPHE: return 40;
            case KeyEvent.KEYCODE_GRAVE: return 41;
            case KeyEvent.KEYCODE_BACKSLASH: return 43;
            case KeyEvent.KEYCODE_COMMA: return 51;
            case KeyEvent.KEYCODE_PERIOD: return 52;
            case KeyEvent.KEYCODE_SLASH: return 53;
            case KeyEvent.KEYCODE_SPACE: return 57;
            default: return 0;
        }
    }
}
