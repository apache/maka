package com.longbridge.nsh;

import android.content.ComponentCallbacks2;

/**
 * When the process lets go of what it keeps only to draw faster ({@link Caches}): for which
 * {@code onTrimMemory} levels, and how often. Plain JDK: the levels are compile-time constants, so this
 * class loads without Android's classes.
 *
 * <p>Pressure while the app shows ({@code RUNNING_LOW}, {@code RUNNING_CRITICAL}) trims every time it is
 * reported: the visible app fills the caches again as it draws. {@code RUNNING_MODERATE} does not trim: the
 * system only starts to run short, and dropping the caches would slow the app down for little.
 *
 * <p>Once the app is hidden ({@code UI_HIDDEN} and above, the only levels Android 14 and later report, with
 * {@code BACKGROUND}), it trims once per stay in the background, as the desktop backends do, and again only for a
 * more severe level than the one it trimmed at: a level repeated, or a milder one, finds nothing new to drop,
 * while a more severe one means the process is closer to being killed and lets go of what a hidden app (whose
 * JS still runs and whose views still load) has cached since. The stay ends when the app shows again
 * ({@link #shown}).
 *
 * <p>{@code onLowMemory} (the whole system short, reported whether the app shows or not) always trims, outside
 * this count: it is rare, and counting it as a background level would hold back the trim of the app's next stay
 * in the background when it comes while the app shows.
 *
 * <p>UI thread only.
 */
final class MemoryTrim {
    @SuppressWarnings("deprecation") // Still reported before Android 14, which reports none of these.
    private static final int RUNNING_MODERATE = ComponentCallbacks2.TRIM_MEMORY_RUNNING_MODERATE;

    private static final int UI_HIDDEN = ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN;

    /** The most severe background level trimmed at since the app last showed; 0: none. */
    private int trimmed;

    /** Whether {@code level} (an {@code onTrimMemory} level) lets go of the caches now; remembers it if so. */
    boolean trims(int level) {
        if (level <= RUNNING_MODERATE) return false;
        if (level < UI_HIDDEN) return true;
        if (level <= trimmed) return false;
        trimmed = level;
        return true;
    }

    /** The app shows again: its next stay in the background trims once more. */
    void shown() {
        trimmed = 0;
    }
}
