package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.os.Bundle;
import android.view.InputDevice;
import android.view.MotionEvent;
import java.util.ArrayList;
import java.util.List;

/**
 * Samsung's S Pen side button: with the button held, Samsung devices report the pen's touches as
 * actions 211 to 214 (down, up, move and cancel) instead of the standard ones. A view group only
 * routes a gesture that starts with {@code ACTION_DOWN}, so no NSH view sees those touches and
 * {@link TouchTracker}'s {@code barrel} stays unset. Both activities pass them on through
 * {@link SamsungPen} as the standard actions with {@link MotionEvent#BUTTON_STYLUS_PRIMARY}, and
 * pressing or releasing the button while the pen is down ends the open gesture with an up where
 * the pen is before the new down.
 *
 * <pre>
 * python3 crates/nsh-platform-android/tests/samsung-pen/run.py
 * </pre>
 */
public final class SamsungPenRegression extends Instrumentation {
    private static final int DOWN = 211, UP = 212, MOVE = 213, CANCEL = 214;
    private static final int PRESSED = MotionEvent.BUTTON_STYLUS_PRIMARY;

    /** Starts the regression on the instrumentation thread. */
    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        try {
            wired();
            standardActions();
            buttonChanges();
            batches();
            passthrough();
            result.putString("stream",
                    "SamsungPenRegression: PASS (actions 211-214, button, gesture breaks, batches)\n");
        } catch (Throwable error) {
            result.putString("stream", "SamsungPenRegression: FAIL "
                    + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        }
        finish(status, result);
    }

    /** Both activities dispatch their touches through the pen's actions. */
    private static void wired() throws ReflectiveOperationException {
        for (Class<?> activity : new Class<?>[] {AppActivity.class, DevActivity.class}) {
            require(activity.getMethod("dispatchTouchEvent", MotionEvent.class)
                    .getDeclaringClass() == activity,
                    activity.getSimpleName() + " does not dispatch Samsung pen touches");
        }
    }

    /** Actions 211 to 214 become DOWN, MOVE, UP and CANCEL with the stylus button pressed. */
    private static void standardActions() {
        SamsungPen pen = new SamsungPen();
        List<Seen> seen = new ArrayList<>();
        int[] actions = {DOWN, MOVE, UP};
        int[] expected = {MotionEvent.ACTION_DOWN, MotionEvent.ACTION_MOVE, MotionEvent.ACTION_UP};
        for (int i = 0; i < actions.length; i++) {
            float x = 10 + i, y = 20 + i;
            seen.clear();
            dispatch(pen, seen, event(actions[i], x, y, MotionEvent.TOOL_TYPE_STYLUS, 0));
            require(seen.size() == 1, "action " + actions[i] + " passed " + seen.size() + " events");
            Seen s = seen.get(0);
            require(s.action == expected[i], "action " + actions[i] + " became " + s.action);
            require((s.buttonState & PRESSED) != 0,
                    "action " + actions[i] + " did not press the stylus button");
            require(s.toolType == MotionEvent.TOOL_TYPE_STYLUS,
                    "action " + actions[i] + " lost the stylus tool type");
            require(s.x == x && s.y == y,
                    "action " + actions[i] + " moved to (" + s.x + ", " + s.y + ")");
        }
        // A cancel is its own gesture and closes it.
        seen.clear();
        dispatch(pen, seen, event(CANCEL, 12, 22, MotionEvent.TOOL_TYPE_STYLUS, 0));
        require(seen.size() == 1, "cancel passed " + seen.size() + " events");
        require(seen.get(0).action == MotionEvent.ACTION_CANCEL,
                "action 214 did not become CANCEL");
        require((seen.get(0).buttonState & PRESSED) != 0, "cancel lost the stylus button");
        // A down after the cancel starts clean, with no extra up.
        seen.clear();
        dispatch(pen, seen, event(DOWN, 14, 24, MotionEvent.TOOL_TYPE_STYLUS, 0));
        require(seen.size() == 1 && seen.get(0).action == MotionEvent.ACTION_DOWN,
                "a down after cancel passed " + seen.size() + " events");
    }

    /** Pressing or releasing the side button while the pen is down ends the open gesture first. */
    private static void buttonChanges() {
        SamsungPen pen = new SamsungPen();
        List<Seen> seen = new ArrayList<>();
        dispatch(pen, seen, event(MotionEvent.ACTION_DOWN, 1, 2, MotionEvent.TOOL_TYPE_STYLUS, 0));
        require(seen.size() == 1 && seen.get(0).action == MotionEvent.ACTION_DOWN
                && seen.get(0).buttonState == 0, "a stylus touch without the button changed");
        // The button goes down mid-gesture: an up where the pen is, then the button's down.
        seen.clear();
        dispatch(pen, seen, event(DOWN, 3, 4, MotionEvent.TOOL_TYPE_STYLUS, 0));
        require(seen.size() == 2, "pressing the button passed " + seen.size() + " events");
        require(seen.get(0).action == MotionEvent.ACTION_UP && seen.get(0).x == 3 && seen.get(0).y == 4,
                "the open gesture did not end with an up where the pen is");
        require(seen.get(1).action == MotionEvent.ACTION_DOWN
                && (seen.get(1).buttonState & PRESSED) != 0,
                "the button's down did not follow the up");
        // The button goes up mid-gesture: the button's gesture ends with an up, then a standard down.
        seen.clear();
        dispatch(pen, seen, event(MotionEvent.ACTION_DOWN, 5, 6, MotionEvent.TOOL_TYPE_STYLUS, 0));
        require(seen.size() == 2, "releasing the button passed " + seen.size() + " events");
        require(seen.get(0).action == MotionEvent.ACTION_UP && seen.get(0).x == 5 && seen.get(0).y == 6,
                "the open gesture did not end with an up where the pen is");
        require(seen.get(1).action == MotionEvent.ACTION_DOWN && seen.get(1).buttonState == 0,
                "the release's down kept the button pressed");
        // Its standard up closes the new gesture.
        seen.clear();
        dispatch(pen, seen, event(MotionEvent.ACTION_UP, 7, 8, MotionEvent.TOOL_TYPE_STYLUS, 0));
        require(seen.size() == 1 && seen.get(0).action == MotionEvent.ACTION_UP,
                "a standard up passed " + seen.size() + " events");
        // A later Samsung down is not split again.
        seen.clear();
        dispatch(pen, seen, event(DOWN, 9, 10, MotionEvent.TOOL_TYPE_STYLUS, 0));
        require(seen.size() == 1 && seen.get(0).action == MotionEvent.ACTION_DOWN,
                "a later down passed " + seen.size() + " events");
    }

    /** A Samsung move keeps the batched samples merged into it. */
    private static void batches() {
        SamsungPen pen = new SamsungPen();
        List<Seen> seen = new ArrayList<>();
        dispatch(pen, seen, event(DOWN, 1, 2, MotionEvent.TOOL_TYPE_STYLUS, 0));
        seen.clear();
        MotionEvent move = event(MOVE, 12, 24, MotionEvent.TOOL_TYPE_STYLUS, 0);
        move.addBatch(1500, 11, 22, 0.5f, 1, 0);
        dispatch(pen, seen, move);
        require(seen.size() == 1, "a Samsung move passed " + seen.size() + " events");
        Seen s = seen.get(0);
        require(s.action == MotionEvent.ACTION_MOVE && s.x == 12 && s.y == 24,
                "the move went to (" + s.x + ", " + s.y + ")");
        require(s.history == 1 && s.historyX == 11 && s.historyY == 22,
                "the move lost its batched sample: " + s.history);
    }

    /** Touches without Samsung's actions pass unchanged. */
    private static void passthrough() {
        SamsungPen pen = new SamsungPen();
        List<Seen> seen = new ArrayList<>();
        dispatch(pen, seen, event(MotionEvent.ACTION_DOWN, 1, 2, MotionEvent.TOOL_TYPE_FINGER, 0));
        require(seen.size() == 1 && seen.get(0).action == MotionEvent.ACTION_DOWN
                && seen.get(0).buttonState == 0 && seen.get(0).toolType == MotionEvent.TOOL_TYPE_FINGER,
                "a finger touch was changed");
        seen.clear();
        dispatch(pen, seen, event(MotionEvent.ACTION_UP, 1, 2, MotionEvent.TOOL_TYPE_FINGER, 0));
        require(seen.size() == 1 && seen.get(0).action == MotionEvent.ACTION_UP,
                "a finger up passed " + seen.size() + " events");
        // Another pen already reports its button state: it is kept.
        pen = new SamsungPen();
        seen.clear();
        dispatch(pen, seen, event(MotionEvent.ACTION_DOWN, 3, 4, MotionEvent.TOOL_TYPE_STYLUS, PRESSED));
        require(seen.size() == 1 && seen.get(0).action == MotionEvent.ACTION_DOWN
                && seen.get(0).buttonState == PRESSED, "another pen's button changed");
        seen.clear();
        dispatch(pen, seen, event(MotionEvent.ACTION_UP, 3, 4, MotionEvent.TOOL_TYPE_STYLUS, PRESSED));
        require(seen.size() == 1 && seen.get(0).action == MotionEvent.ACTION_UP,
                "another pen's up passed " + seen.size() + " events");
    }

    /** Passes {@code e} through {@code pen}, recording what reaches the activity, and recycles it. */
    private static void dispatch(SamsungPen pen, List<Seen> seen, MotionEvent e) {
        try {
            require(pen.dispatch(e, event -> {
                seen.add(new Seen(event));
                return true;
            }), "the event was not handled");
        } finally {
            e.recycle();
        }
    }

    /** A stylus touch at ({@code x}, {@code y}) with {@code action} and {@code buttonState}. */
    private static MotionEvent event(int action, float x, float y, int toolType, int buttonState) {
        MotionEvent.PointerProperties[] properties = {new MotionEvent.PointerProperties()};
        properties[0].id = 0;
        properties[0].toolType = toolType;
        MotionEvent.PointerCoords[] coords = {new MotionEvent.PointerCoords()};
        coords[0].x = x;
        coords[0].y = y;
        coords[0].pressure = 0.5f;
        coords[0].size = 1;
        return MotionEvent.obtain(1000, 2000, action, 1, properties, coords, 0, buttonState,
                1, 1, 0, 0, InputDevice.SOURCE_STYLUS, 0);
    }

    /** What reached the activity: the parts of a MotionEvent that the regression checks. */
    private static final class Seen {
        final int action, buttonState, toolType, history;
        final float x, y, historyX, historyY;

        Seen(MotionEvent e) {
            action = e.getActionMasked();
            buttonState = e.getButtonState();
            toolType = e.getToolType(0);
            x = e.getX();
            y = e.getY();
            history = e.getHistorySize();
            historyX = history > 0 ? e.getHistoricalX(0) : Float.NaN;
            historyY = history > 0 ? e.getHistoricalY(0) : Float.NaN;
        }
    }

    private static void require(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }
}
