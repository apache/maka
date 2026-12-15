package com.longbridge.nsh;

/**
 * Coverage for which {@code onTrimMemory} levels let go of the caches, and how often. Plain JDK, no Android APIs
 * at run time (the levels are compile-time constants):
 *
 * <pre>
 * javac -classpath $ANDROID_HOME/platforms/android-35/android.jar -d target/java-tests \
 *   crates/nsh-platform-android/java/com/longbridge/nsh/MemoryTrim.java \
 *   crates/nsh-platform-android/tests/java/com/longbridge/nsh/MemoryTrimTest.java
 * java -cp target/java-tests com.longbridge.nsh.MemoryTrimTest
 * </pre>
 */
public final class MemoryTrimTest {
    // ComponentCallbacks2's levels, as the system reports them.
    private static final int RUNNING_MODERATE = 5, RUNNING_LOW = 10, RUNNING_CRITICAL = 15;
    private static final int UI_HIDDEN = 20, BACKGROUND = 40, MODERATE = 60, COMPLETE = 80;

    public static void main(String[] args) {
        // While the app shows: the system starting to run short trims nothing, real pressure trims every time.
        MemoryTrim trim = new MemoryTrim();
        check("RUNNING_MODERATE keeps the caches", !trim.trims(RUNNING_MODERATE));
        check("RUNNING_LOW trims", trim.trims(RUNNING_LOW));
        check("RUNNING_LOW again trims again", trim.trims(RUNNING_LOW));
        check("RUNNING_CRITICAL trims", trim.trims(RUNNING_CRITICAL));
        check("a level below every trim level keeps them", !trim.trims(0));

        // Into the background (Android 14 and later: UI_HIDDEN, then BACKGROUND).
        trim = new MemoryTrim();
        check("UI_HIDDEN trims", trim.trims(UI_HIDDEN));
        check("UI_HIDDEN repeated does not", !trim.trims(UI_HIDDEN));
        check("BACKGROUND, more severe, trims again", trim.trims(BACKGROUND));
        check("BACKGROUND repeated does not", !trim.trims(BACKGROUND));
        check("UI_HIDDEN after it, milder, does not", !trim.trims(UI_HIDDEN));
        check("MODERATE trims again", trim.trims(MODERATE));
        check("COMPLETE trims again", trim.trims(COMPLETE));
        check("COMPLETE repeated does not", !trim.trims(COMPLETE));

        // Shown again: the next stay in the background trims once more.
        trim.shown();
        check("UI_HIDDEN after showing trims", trim.trims(UI_HIDDEN));

        // Pressure while shown is not held back by an earlier background stay.
        trim = new MemoryTrim();
        check("BACKGROUND trims", trim.trims(BACKGROUND));
        check("RUNNING_CRITICAL still trims", trim.trims(RUNNING_CRITICAL));
        System.out.println("ok");
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }
}
