package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Bundle;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewTreeObserver;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.BooleanSupplier;

/**
 * Native instrumentation (#5263): a modal's dialog window draws its first frame where its entrance starts, never at
 * rest. A slide's first frame has the content its height down. Animated values set in the batch that shows the
 * modal (a sheet's backdrop fade and panel offset, before its window is laid out) are on its views by that frame.
 */
public final class ModalFirstFrameRegression extends Instrumentation {
    private static final int SLIDE = 9101;
    private static final int BOUND = 9102;
    /** `ModalHost.animation`. */
    private static final int ANIMATION_SLIDE = 0, ANIMATION_NONE = 2;

    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        AtomicReference<Activity> current = new AtomicReference<>();
        try {
            Intent intent = new Intent(getTargetContext(), AppActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            Activity activity = startActivitySync(intent);
            current.set(activity);
            NshView view = viewOf(activity);
            await(() -> view.isAttachedToWindow() && view.getHeight() > 0, "the app's view never laid out");
            StringBuilder failures = new StringBuilder();
            for (int round = 1; round <= 3; round++) {
                try { slide(view.mounter(), round); }
                catch (AssertionError e) { failures.append(e.getMessage()).append('\n'); }
                try { bound(view.mounter(), round); }
                catch (AssertionError e) { failures.append(e.getMessage()).append('\n'); }
            }
            require(failures.length() == 0, "\n" + failures);
            result.putString("stream", "ModalFirstFrameRegression: PASS (slide, values bound as it shows; 3 rounds)\n");
        } catch (Throwable error) {
            result.putString("stream", "ModalFirstFrameRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            Activity activity = current.get();
            if (activity != null) onMain(activity::finish);
        }
        finish(status, result);
    }

    /** `Dialog animation="slide"`: the first frame has the content its (laid out) height down. */
    private void slide(Mounter mounter, int round) throws Exception {
        float[] first = new float[2];
        ModalHost modal = show(mounter, SLIDE, ANIMATION_SLIDE, null, frame -> {
            View container = (View) frame.root.getParent().getParent();
            first[0] = container.getTranslationY();
            first[1] = container.getHeight();
        });
        require(first[1] > 0, "slide " + round + ": the container drew unlaid out");
        require(first[0] >= first[1] - 1,
                "slide " + round + ": first frame at translationY " + first[0] + " of height " + first[1]
                        + " (drawn at rest before the slide)");
        close(modal);
    }

    /**
     * A sheet's window does not animate (`ModalAnimation::None`); its backdrop and panel do, their start values
     * bound in the batch that shows it. Here the modal's root stands for them: faded out and moved left as it shows.
     */
    private void bound(Mounter mounter, int round) throws Exception {
        float[] first = new float[2];
        float density = mounter.context.getResources().getDisplayMetrics().density;
        ModalHost modal = show(mounter, BOUND, ANIMATION_NONE, m -> {
            mounter.views.put(BOUND, m.root);
            float target = Float.intBitsToFloat(BOUND);
            // `[animating, (view, prop, value)*]`: alpha (0) to 0, translateX (1) to -100.
            mounter.outputs(new float[] {0, target, 0, 0f, target, 1, -100f});
        }, frame -> {
            first[0] = frame.root.getAlpha();
            first[1] = frame.root.getTranslationX();
        });
        require(first[0] == 0f, "bound " + round + ": first frame at alpha " + first[0] + " (its static look)");
        require(Math.abs(first[1] + 100 * density) < 1,
                "bound " + round + ": first frame at translationX " + first[1] + ", not " + (-100 * density));
        onMain(() -> {
            mounter.views.remove(BOUND);
            modal.root.setAlpha(1);
            modal.root.setTranslationX(0);
        });
        close(modal);
    }

    interface Shown { void run(ModalHost modal); }

    /**
     * Shows modal {@code id} (then {@code inBatch} in the same main-thread turn, as a batch's outputs follow its
     * show), and records its window's first drawn frame with {@code onFirstFrame}.
     */
    private ModalHost show(Mounter mounter, int id, int animation, Shown inBatch, Shown onFirstFrame)
            throws Exception {
        AtomicReference<ModalHost> made = new AtomicReference<>();
        AtomicBoolean drawn = new AtomicBoolean();
        onMain(() -> {
            ModalHost modal = new ModalHost(mounter.context, mounter, id);
            modal.animation = animation;
            made.set(modal);
            modal.show();
            View window = modal.window();
            require(window != null, "the modal's window did not show");
            // Not drawn yet: a floating observer, merged into the window's as it is attached.
            window.getViewTreeObserver().addOnDrawListener(new ViewTreeObserver.OnDrawListener() {
                @Override public void onDraw() {
                    if (drawn.getAndSet(true)) return;
                    onFirstFrame.run(modal);
                    ViewTreeObserver.OnDrawListener self = this;
                    window.post(() -> window.getViewTreeObserver().removeOnDrawListener(self));
                }
            });
            if (inBatch != null) inBatch.run(modal);
        });
        await(drawn::get, "the modal's window never drew");
        return made.get();
    }

    private void close(ModalHost modal) throws Exception {
        onMain(modal::dismiss);
        await(() -> !modal.shown() && modal.window() == null, "the modal did not close");
        // The dismissal's animation ends before the next modal shows.
        Thread.sleep(400);
        waitForIdleSync();
    }

    private static NshView viewOf(Activity activity) {
        ViewGroup content = activity.findViewById(android.R.id.content);
        View child = content == null || content.getChildCount() == 0 ? null : content.getChildAt(0);
        require(child instanceof NshView, "the activity shows no NshView");
        return (NshView) child;
    }

    private void onMain(Runnable action) {
        AtomicReference<Throwable> failure = new AtomicReference<>();
        runOnMainSync(() -> {
            try { action.run(); }
            catch (Throwable error) { failure.set(error); }
        });
        if (failure.get() != null) throw new AssertionError(failure.get());
    }

    private void await(BooleanSupplier condition, String message) throws Exception {
        long deadline = android.os.SystemClock.uptimeMillis() + 5000;
        AtomicBoolean done = new AtomicBoolean();
        do {
            onMain(() -> done.set(condition.getAsBoolean()));
            if (done.get()) return;
            Thread.sleep(20);
        } while (android.os.SystemClock.uptimeMillis() < deadline);
        throw new AssertionError(message);
    }

    private static void require(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }
}
