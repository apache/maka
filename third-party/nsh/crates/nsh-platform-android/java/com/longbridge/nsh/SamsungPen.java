package com.longbridge.nsh;

import android.view.MotionEvent;
import java.util.function.Predicate;

/**
 * Samsung's S Pen side button, as Android's standard stylus button. While the button is held,
 * Samsung devices report the pen's touches with actions of their own (211 to 214: down, up, move
 * and cancel) in place of the standard ones. A view group only routes a gesture that starts with
 * {@code ACTION_DOWN}, so those touches would stop at the window's root, and no view (nor
 * {@link TouchTracker}'s {@code barrel}) would see them. The activities pass them on with the
 * standard actions and {@link MotionEvent#BUTTON_STYLUS_PRIMARY} pressed, as other pens report
 * their button.
 *
 * <p>Pressing or releasing the button while the pen is down starts a new gesture (a down) without
 * ending the open one. The open gesture then ends with an up where the pen is, so what it drew is
 * kept, not cancelled.
 */
final class SamsungPen {
    private static final int DOWN = 211;
    private static final int UP = 212;
    private static final int MOVE = 213;
    private static final int CANCEL = 214;

    /** Whether a gesture is down, and whether it came with Samsung's actions. */
    private boolean down;
    private boolean held;

    /** Passes {@code e} to {@code next} ({@code Activity.dispatchTouchEvent}), standard. */
    boolean dispatch(MotionEvent e, Predicate<MotionEvent> next) {
        boolean samsung = isSamsung(e);
        MotionEvent s = samsung ? standard(e) : e;
        try {
            int action = s.getActionMasked();
            if (action == MotionEvent.ACTION_DOWN && down && (samsung || held)) {
                MotionEvent up = MotionEvent.obtain(s);
                up.setAction(MotionEvent.ACTION_UP);
                next.test(up);
                up.recycle();
            }
            if (action == MotionEvent.ACTION_DOWN) {
                down = true;
                held = samsung;
            } else if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) {
                down = false;
            }
            return next.test(s);
        } finally {
            if (s != e) s.recycle();
        }
    }

    private static boolean isSamsung(MotionEvent e) {
        int action = e.getActionMasked();
        return action >= DOWN && action <= CANCEL;
    }

    /**
     * {@code e} with the standard action and the stylus button pressed: its batched samples and
     * then its current one, in its coordinates. {@code MotionEvent} has no public way to change
     * the buttons of a copy, so this builds a new event.
     */
    private static MotionEvent standard(MotionEvent e) {
        int action;
        switch (e.getActionMasked()) {
            case DOWN:
                action = MotionEvent.ACTION_DOWN;
                break;
            case UP:
                action = MotionEvent.ACTION_UP;
                break;
            case MOVE:
                action = MotionEvent.ACTION_MOVE;
                break;
            default:
                action = MotionEvent.ACTION_CANCEL;
        }
        int pointers = e.getPointerCount();
        int history = e.getHistorySize();
        MotionEvent.PointerProperties[] properties = new MotionEvent.PointerProperties[pointers];
        MotionEvent.PointerCoords[] coords = new MotionEvent.PointerCoords[pointers];
        for (int i = 0; i < pointers; i++) {
            properties[i] = new MotionEvent.PointerProperties();
            e.getPointerProperties(i, properties[i]);
            coords[i] = new MotionEvent.PointerCoords();
        }
        MotionEvent s = null;
        for (int h = 0; h <= history; h++) {
            for (int i = 0; i < pointers; i++) {
                if (h < history) e.getHistoricalPointerCoords(i, h, coords[i]);
                else e.getPointerCoords(i, coords[i]);
            }
            long time = h < history ? e.getHistoricalEventTime(h) : e.getEventTime();
            if (s == null) {
                s = MotionEvent.obtain(e.getDownTime(), time, action, pointers, properties, coords,
                        e.getMetaState(), e.getButtonState() | MotionEvent.BUTTON_STYLUS_PRIMARY,
                        e.getXPrecision(), e.getYPrecision(), e.getDeviceId(), e.getEdgeFlags(),
                        e.getSource(), e.getFlags());
            } else {
                s.addBatch(time, coords, e.getMetaState());
            }
        }
        return s;
    }
}
