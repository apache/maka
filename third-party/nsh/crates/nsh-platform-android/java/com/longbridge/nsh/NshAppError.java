package com.longbridge.nsh;

/** An error of the app an {@link NshView} runs ({@link NshView#setAppErrorListener}). */
public final class NshAppError {
    /** What went wrong. */
    public enum Kind {
        /** The app did not start: it could not be read, threw as it was evaluated, or its engine could not be made. */
        LOAD,
        /** An exception escaped a callback (an event handler, a timer, a promise). The app keeps running. */
        UNCAUGHT,
        /**
         * The app was stopped: it ran out of memory or went over a limit. None of its JS runs again and its views stay
         * as they were.
         */
        STOPPED,
        /** A development update could not be evaluated; the app keeps the modules that ran. */
        HOT_UPDATE,
        /** A file the app needs (a font) could not be loaded. */
        ASSET
    }

    /** The kinds as {@code host.rs} sends them ({@code app_error_kind}). */
    static final int LOAD = 0, UNCAUGHT = 1, STOPPED = 2, HOT_UPDATE = 3, ASSET = 4;

    /** What went wrong. */
    public final Kind kind;
    /** The message ({@code Error: boom}), without the stack. */
    public final String message;
    /** The JS stack, mapped to the app's sources when the bundle has a source map; null for an error without one. */
    public final String stack;

    NshAppError(Kind kind, String message, String stack) {
        this.kind = kind;
        this.message = message;
        this.stack = stack;
    }

    /**
     * Whether the app cannot go on ({@link Kind#LOAD} or {@link Kind#STOPPED}): fall back to another build here.
     *
     * @return whether it is fatal
     */
    public boolean isFatal() {
        return kind == Kind.LOAD || kind == Kind.STOPPED;
    }

    /** The error as {@link NshView.ErrorListener} hears it: the message, then the stack. */
    String text() {
        return stack == null ? message : message + "\n" + stack;
    }

    /** The kind of a native value. An unknown one is {@code UNCAUGHT}: it does not claim that the app stopped. */
    static Kind kind(int value) {
        switch (value) {
            case LOAD: return Kind.LOAD;
            case STOPPED: return Kind.STOPPED;
            case HOT_UPDATE: return Kind.HOT_UPDATE;
            case ASSET: return Kind.ASSET;
            default: return Kind.UNCAUGHT;
        }
    }
}
