package com.longbridge.nsh;

import android.content.ComponentCallbacks2;
import android.content.Context;
import android.content.res.Configuration;
import android.util.Log;

/**
 * Lets go of what the process keeps only to draw faster when the system runs short of memory or the app goes to
 * the background ({@link MemoryTrim} says when): prefetched bytes ({@link Images}), baked shadows ({@link Decor}),
 * canvas shadow masks ({@link CanvasShadows}), pictures of what is behind blurs ({@link Backdrop}), menu icons ({@link SystemMenus}), and bitmaps and drawings in the
 * shared Rust budget ({@link Native#trimCaches}). A view holds a lease while it shows a cached bitmap, and the caches
 * are filled again as views ask.
 *
 * <p>One callback per process, registered on the application's context by the first view created, so it serves a
 * packaged app and an app embedding NSH alike, whichever activities show the views. The system calls it on the UI
 * thread; the Rust caches are cleared there too, without waiting for any engine.
 */
final class Caches {
    private static final String TAG = "nsh";
    private static boolean watching;
    private static final MemoryTrim TRIM = new MemoryTrim();

    private Caches() {}

    /** Starts following memory pressure for the process, once (UI thread). */
    static void watch(Context context) {
        if (watching) return;
        watching = true;
        Context app = context.getApplicationContext();
        (app != null ? app : context).registerComponentCallbacks(new ComponentCallbacks2() {
            @Override
            public void onTrimMemory(int level) {
                if (TRIM.trims(level)) clear(level);
            }

            @Override
            public void onLowMemory() {
                // Always, outside MemoryTrim's count (see there).
                clear(-1);
            }

            @Override
            public void onConfigurationChanged(Configuration configuration) {}
        });
    }

    /** One of the app's views shows (UI thread): its next stay in the background trims again. */
    static void shown() {
        TRIM.shown();
    }

    /** Drops the caches, for {@code onTrimMemory}'s {@code level} (-1: {@code onLowMemory}). */
    private static void clear(int level) {
        Images.clearCaches();
        Decor.clearCaches();
        CanvasShadows.clearCaches();
        Backdrop.clearCaches();
        SystemMenus.clearCaches();
        Native.trimCaches();
        Log.i(TAG, (level < 0 ? "low memory" : "memory trim (level " + level + ")")
                + ": image and drawing caches cleared");
    }
}
