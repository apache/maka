package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Bundle;
import android.view.View;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;

/**
 * A view removed under a layout animation with a {@code delete} phase fades out where it was, with what is in it. The
 * core sends the {@code DELETE} of the whole subtree in the batch of its {@code REMOVE}: before the fix the delete ended
 * the fade as it started, and the view vanished in one frame.
 *
 * <pre>
 * python3 crates/nsh-platform-android/tests/exit-fade/run.py
 * </pre>
 */
public final class ExitFadeRegression extends Instrumentation {
    private static final int CREATE = 0, INSERT = 1, REMOVE = 2, DELETE = 3, LAYOUT_ANIMATION = 20;
    private static final int ROOT = 1, UNDER = 10, CARD = 11, LABEL = 12, INPUT = 13, STACK = 14, PAGE = 15, SCROLL = 16;
    private static final int FADE = 400;
    private HostActivity host;

    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        try {
            Intent intent = new Intent(getTargetContext(), HostActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            host = (HostActivity) startActivitySync(intent);
            waitForIdleSync();
            fades(new int[] {CARD, LABEL});
            fades(new int[] {LABEL, CARD});
            holdsItsPage(new int[] {CARD, LABEL, STACK, PAGE});
            holdsItsPage(new int[] {PAGE, STACK, LABEL, CARD});
            leavesAlone();
            touchedAsItGoes();
            turnsBackFromAppearing();
            backBeforeItsEnd();
            stops();
            result.putString("stream", "ExitFadeRegression: PASS (fades out whichever is deleted first, keeps a stack's page, takes no touch or focus, touched as it goes, removed while it appears, back before its end, app stopped)\n");
        } catch (Throwable error) {
            result.putString("stream", "ExitFadeRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (host != null) onMain(host::finish);
        }
        finish(status, result);
    }

    /** The card fades from 1 to 0 frame by frame, its label in it, and is gone after. */
    private void fades(int[] order) throws Exception {
        onMain(() -> host.show());
        Mounter m = host.owner.mounter();
        View card = m.views.get(CARD), label = m.views.get(LABEL);
        List<Float> alphas = film(card, () -> {
            m.apply(words(animation(false, FADE), REMOVE, CARD, DELETE, order[0], DELETE, order[1]), new Object[0], 0);
            require(card.getParent() != null, "the card still shows after the batch that deletes it");
            require(label.getParent() != null && label.isAttachedToWindow(), "and its label in it");
            require(m.views.get(CARD) == null && m.views.get(LABEL) == null, "the mounter forgot both");
        });
        int between = 0;
        for (int i = 0; i < alphas.size(); i++) {
            float alpha = alphas.get(i);
            if (alpha > 0 && alpha < 1) between++;
            require(i == 0 || alpha <= alphas.get(i - 1), "it only fades: " + alphas);
        }
        require(between >= 5, "it fades frame by frame: " + alphas);
        onMain(() -> {
            require(card.getParent() == null && label.getParent() == null, "both are gone once it has faded");
            require(m.root.getChildCount() == 1, "only the view under it stays");
        });
        clear();
    }

    /** A stack in the card keeps its page while the card fades. */
    private void holdsItsPage(int[] order) throws Exception {
        onMain(() -> host.show());
        Mounter m = host.owner.mounter();
        onMain(() -> m.apply(words(CREATE, STACK, 5, CREATE, PAGE, 6, INSERT, STACK, PAGE, -1, INSERT, CARD, STACK, -1), new Object[0], 0));
        View card = m.views.get(CARD), page = m.views.get(PAGE);
        onMain(() -> {
            require(page.isAttachedToWindow(), "the page shows");
            m.apply(words(animation(false, FADE), REMOVE, CARD, DELETE, order[0], DELETE, order[1], DELETE, order[2], DELETE, order[3]), new Object[0], 0);
            require(page.isAttachedToWindow(), "the page stays in the card that fades");
        });
        awaitGone(card);
        onMain(() -> require(page.getParent() == null, "the page goes with it"));
        clear();
    }

    /** While it fades it takes no touch, holds no focus, and a screen reader passes over it. */
    private void leavesAlone() throws Exception {
        onMain(() -> host.show());
        Mounter m = host.owner.mounter();
        View card = m.views.get(CARD);
        onMain(() -> {
            InputBox input = new InputBox(host, m, INPUT);
            HostActivity.place(input, 0, 0, 100, 50);
            ((Box) card).container().addView(input);
            m.views.put(INPUT, input);
        });
        waitForIdleSync();
        onMain(() -> {
            require(((InputBox) m.views.get(INPUT)).edit.requestFocus(), "the field has the focus");
            require(TouchTracker.deepest(m.root, 50, 120) == m.views.get(LABEL), "the label is under the finger");
            m.apply(words(animation(false, FADE), REMOVE, CARD, DELETE, CARD, DELETE, LABEL, DELETE, INPUT), new Object[0], 0);
            require(card.getParent() != null, "the card still shows");
            require(!card.hasFocus(), "the focus left the field in it");
            require(TouchTracker.deepest(m.root, 50, 120) == m.views.get(UNDER), "the finger reaches the view under it");
            require(card.getImportantForAccessibility() == View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS,
                    "a screen reader passes over it");
        });
        awaitGone(card);
        clear();
    }

    /** Deleted under a finger, its touch is cancelled, as when a view leaves the window. */
    private void touchedAsItGoes() throws Exception {
        Mounter m = host.owner.mounter();
        onMain(() -> {
            m.apply(words(CREATE, SCROLL, 3, INSERT, ROOT, SCROLL, -1), new Object[0], 0);
            HostActivity.place(m.views.get(SCROLL), 0, 0, 300, 300);
            m.root.requestLayout();
        });
        waitForIdleSync();
        ScrollBox scroll = (ScrollBox) m.views.get(SCROLL);
        onMain(() -> {
            long now = android.os.SystemClock.uptimeMillis();
            android.view.MotionEvent down = android.view.MotionEvent.obtain(now, now, android.view.MotionEvent.ACTION_DOWN, 50, 50, 0);
            scroll.dispatchTouchEvent(down);
            down.recycle();
            require(scroll.touching, "the finger is on it");
            m.apply(words(animation(false, FADE), REMOVE, SCROLL, DELETE, SCROLL), new Object[0], 0);
            require(scroll.getParent() != null, "it fades");
            require(!scroll.touching, "its touch ended");
        });
        awaitGone(scroll);
        clear();
    }

    /** Removed while it still fades in, it fades out from where it is: the fade in ends. */
    private void turnsBackFromAppearing() throws Exception {
        onMain(() -> host.show());
        Mounter m = host.owner.mounter();
        onMain(() -> m.apply(words(REMOVE, CARD, DELETE, CARD, DELETE, LABEL), new Object[0], 0));
        View[] card = new View[1];
        onMain(() -> {
            m.apply(words(animation(true, 2 * FADE), CREATE, CARD, 0, INSERT, ROOT, CARD, -1), new Object[0], 0);
            card[0] = m.views.get(CARD);
        });
        Thread.sleep(FADE);
        List<Float> alphas = film(card[0], () -> m.apply(words(animation(false, FADE / 2), REMOVE, CARD, DELETE, CARD), new Object[0], 0));
        for (int i = 1; i < alphas.size(); i++) require(alphas.get(i) <= alphas.get(i - 1), "it only fades out: " + alphas);
        require(alphas.get(0) > 0.1f && alphas.get(0) < 0.9f, "from where it was: " + alphas);
        clear();
    }

    /** A view the app only took out, and puts back while it fades, shows again without what was deleted in it. */
    private void backBeforeItsEnd() throws Exception {
        onMain(() -> host.show());
        Mounter m = host.owner.mounter();
        View card = m.views.get(CARD), label = m.views.get(LABEL);
        onMain(() -> m.apply(words(animation(false, FADE), REMOVE, CARD, DELETE, LABEL), new Object[0], 0));
        Thread.sleep(FADE / 4);
        onMain(() -> {
            require(label.getParent() != null, "the deleted label shows while the card fades");
            m.apply(words(INSERT, ROOT, CARD, -1), new Object[0], 0);
            require(card.getParent() != null, "the card is back");
            require(card.getAlpha() == 1, "in full (" + card.getAlpha() + ")");
            require(label.getParent() == null, "without its label");
        });
        Thread.sleep(2 * FADE);
        onMain(() -> require(card.getParent() != null, "the card stays"));
        clear();
    }

    /** The app stops while a view fades: it goes at once. */
    private void stops() {
        onMain(() -> host.show());
        Mounter m = host.owner.mounter();
        View card = m.views.get(CARD);
        onMain(() -> {
            m.apply(words(animation(false, FADE), REMOVE, CARD, DELETE, CARD, DELETE, LABEL), new Object[0], 0);
            require(card.getParent() != null, "the card fades");
            m.cancelAnimations();
            require(card.getParent() == null, "it went with the app");
        });
        clear();
    }

    /** {@code LAYOUT_ANIMATION} (`encode.rs`): a linear fade of {@code ms}, in or out. */
    private static int[] animation(boolean create, int ms) {
        int[] phase = {1, 0, 0, 0, Float.floatToIntBits(ms), 0};
        int[] all = new int[9];
        all[0] = LAYOUT_ANIMATION;
        System.arraycopy(phase, 0, all, create ? 1 : 3, phase.length);
        return all;
    }

    private static byte[] words(Object... parts) {
        List<Integer> all = new ArrayList<>();
        for (Object part : parts) {
            if (part instanceof int[]) for (int word : (int[]) part) all.add(word);
            else all.add((Integer) part);
        }
        ByteBuffer b = ByteBuffer.allocate(4 * all.size()).order(ByteOrder.LITTLE_ENDIAN);
        for (int word : all) b.putInt(word);
        return b.array();
    }

    /** Runs {@code action}, then the opacity of {@code v} at each frame until it left the window. */
    private List<Float> film(View v, Runnable action) throws Exception {
        List<Float> alphas = new ArrayList<>();
        CountDownLatch gone = new CountDownLatch(1);
        onMain(() -> {
            alphas.add(v.getAlpha());
            v.getViewTreeObserver().addOnPreDrawListener(new android.view.ViewTreeObserver.OnPreDrawListener() {
                @Override public boolean onPreDraw() {
                    if (v.isAttachedToWindow()) {
                        alphas.add(v.getAlpha());
                        return true;
                    }
                    host.owner.getViewTreeObserver().removeOnPreDrawListener(this);
                    gone.countDown();
                    return true;
                }
            });
            action.run();
            host.owner.invalidate();
        });
        require(gone.await(5, TimeUnit.SECONDS), "it never left: " + alphas);
        return alphas;
    }

    private void awaitGone(View v) throws Exception {
        for (int i = 0; i < 100 && v.getParent() != null; i++) Thread.sleep(20);
        require(v.getParent() == null, "it never left");
    }

    private void clear() {
        onMain(host::clear);
        waitForIdleSync();
    }

    private void onMain(Runnable action) {
        AtomicReference<Throwable> failure = new AtomicReference<>();
        runOnMainSync(() -> { try { action.run(); } catch (Throwable error) { failure.set(error); } });
        if (failure.get() != null) throw new AssertionError(failure.get());
    }

    private static void require(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    /** A host view with no engine: the test sends the batches the core would. */
    public static final class HostActivity extends Activity {
        NshView owner;

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            owner = new NshView(this);
            owner.destroy();
            setContentView(owner);
        }

        /** A view, and over it a card with a label in it. */
        void show() {
            Mounter m = owner.mounter();
            box(m.root, UNDER);
            box(box(m.root, CARD).container(), LABEL);
        }

        private Box box(android.view.ViewGroup parent, int id) {
            Mounter m = owner.mounter();
            Box box = new Box(this, m, id);
            place(box, 0, 0, 300, 300);
            parent.addView(box);
            m.views.put(id, box);
            return box;
        }

        static void place(View v, int left, int top, int width, int height) {
            Box.Frame f = Box.frame(v);
            f.left = left;
            f.top = top;
            f.right = left + width;
            f.bottom = top + height;
        }

        void clear() {
            Mounter m = owner.mounter();
            for (int id : new int[] {LABEL, CARD, UNDER}) m.delete(id);
            m.root.removeAllViews();
        }

        @Override protected void onDestroy() {
            if (owner != null) owner.destroy();
            super.onDestroy();
        }
    }
}
