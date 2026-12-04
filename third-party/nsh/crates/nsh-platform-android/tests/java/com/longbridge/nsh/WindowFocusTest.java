package com.longbridge.nsh;

/**
 * Coverage for `lifecycle()` following the app's window focus: inactive while none of the app's windows has the
 * focus (the notification shade, a system dialog), never for the focus passing to a window of the app's own. Plain
 * JDK, no Android APIs:
 *
 * <pre>
 * javac -d target/java-tests \
 *   crates/nsh-platform-android/java/com/longbridge/nsh/WindowFocus.java \
 *   crates/nsh-platform-android/tests/java/com/longbridge/nsh/WindowFocusTest.java
 * java -cp target/java-tests com.longbridge.nsh.WindowFocusTest
 * </pre>
 */
public final class WindowFocusTest {
    /** The settle task last asked for, run when the test says the delay passed. */
    private static Runnable due;

    public static void main(String[] args) {
        // The activity's state wins but over a resumed activity.
        check("resumed with the focus is active", WindowFocus.lifecycle(0, true) == 0);
        check("resumed without the focus is inactive", WindowFocus.lifecycle(0, false) == 1);
        check("paused stays inactive with the focus back", WindowFocus.lifecycle(1, true) == 1);
        check("paused without the focus is inactive", WindowFocus.lifecycle(1, false) == 1);
        check("stopped stays in the background", WindowFocus.lifecycle(2, false) == 2);
        check("stopped with the focus stays in the background", WindowFocus.lifecycle(2, true) == 2);

        WindowFocus focus = new WindowFocus((ms, task) -> {
            check("it settles after " + WindowFocus.SETTLE_MS + " ms", ms == WindowFocus.SETTLE_MS);
            due = task;
        });
        int[] changes = {0};
        focus.listen(() -> changes[0]++);
        Object activity = "activity", dialog = "dialog", menu = "menu";
        check("focused before any window reports", focus.has());

        focus.set(activity, true);
        settle();
        check("the activity's window has it", focus.has() && changes[0] == 0);

        // An own dialog takes the focus: the activity's window loses it first, then the dialog has it.
        focus.set(activity, false);
        focus.set(dialog, true);
        settle();
        check("a hand-off to an own window keeps the app focused", focus.has() && changes[0] == 0);
        // And back, the dialog's loss reported first.
        focus.set(dialog, false);
        focus.set(activity, true);
        settle();
        check("the hand-off back keeps it", focus.has() && changes[0] == 0);

        // The notification shade: the activity's window loses the focus, and no window of the app gets it.
        focus.set(activity, false);
        check("nothing changes before the reports settle", focus.has() && changes[0] == 0);
        settle();
        check("with no window of the app focused, it is not", !focus.has() && changes[0] == 1);
        focus.set(activity, true);
        check("the focus back makes it focused again at once", focus.has() && changes[0] == 2);
        settle();

        // The shade over an own menu: the menu loses it, then the menu goes, and the activity's window has it again.
        focus.set(activity, false);
        focus.set(menu, true);
        settle();
        focus.set(menu, false);
        settle();
        check("the shade over a menu takes it", !focus.has() && changes[0] == 3);
        focus.set(activity, true);
        settle();
        check("closing the shade gives it back", focus.has() && changes[0] == 4);

        // A report that changes nothing asks for no settling.
        due = null;
        focus.set(activity, true);
        check("a repeated report settles nothing", due == null);

        // A window that never had the focus says so first (attached under the open notification shade).
        WindowFocus first = new WindowFocus((ms, task) -> due = task);
        first.set("view", false);
        check("the first report of no focus waits to settle", first.has());
        settle();
        check("then the app has no focus", !first.has());

        // The last view goes, and one that comes to a focused window reads the focus at once.
        WindowFocus replaced = new WindowFocus((ms, task) -> due = task);
        replaced.set("old view", true);
        replaced.set("old view", false);
        settle();
        check("with its last window gone, the app has no focus", !replaced.has());
        replaced.set("new view", true);
        check("a view attached to a focused window has it at once", replaced.has());
        System.out.println("WindowFocusTest: PASS");
    }

    private static void settle() {
        Runnable task = due;
        due = null;
        if (task != null) task.run();
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }
}
