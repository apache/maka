package com.longbridge.nsh;

import android.accessibilityservice.AccessibilityServiceInfo;
import android.app.Activity;
import android.app.Instrumentation;
import android.app.UiAutomation;
import android.content.Intent;
import android.os.Bundle;
import android.os.SystemClock;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.accessibility.AccessibilityEvent;
import android.view.accessibility.AccessibilityManager;
import android.view.accessibility.AccessibilityNodeInfo;
import android.widget.FrameLayout;
import android.widget.MediaController;
import android.widget.SeekBar;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.concurrent.atomic.AtomicReference;

/**
 * Native instrumentation: while a screen reader explores by touch, a video without a label has its controls up from the
 * start and keeps them; without one they hide as after a touch. A playing video's bar speaks only as its user moves it.
 */
public final class VideoExplorationRegression extends Instrumentation {
    /** Longer than the controls show after a touch. */
    private static final long PAST_TIMEOUT = 3600;

    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        HostActivity host = null;
        try {
            Intent intent = new Intent(getTargetContext(), HostActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            host = (HostActivity) startActivitySync(intent);
            HostActivity h = host;
            waitForIdleSync();
            check(!h.accessibility.isTouchExplorationEnabled(), "the device explores by touch already: turn TalkBack off");
            check(!shown(h.before), "the controls are up without a screen reader");

            explore(h, true);
            check(shown(h.before), "a screen reader that starts has the controls up");
            onMain(() -> h.after = h.video(2, 400));
            waitForIdleSync();
            check(shown(h.after), "a video made under a screen reader has them up");
            int buttons = buttons(getUiAutomation().getRootInActiveWindow());
            check(buttons == 6, "a screen reader finds three buttons a video, found " + buttons);
            SystemClock.sleep(PAST_TIMEOUT);
            check(shown(h.before) && shown(h.after), "they stay up under a screen reader");

            explore(h, false);
            check(shown(h.before) && shown(h.after), "they do not vanish as the screen reader stops");
            SystemClock.sleep(PAST_TIMEOUT);
            check(!shown(h.before) && !shown(h.after), "they hide once it stopped");

            onMain(() -> h.root.removeView(h.after));
            explore(h, true);
            check(shown(h.before), "a screen reader that starts again has them up");
            check(!shown(h.after), "a removed video still listens");
            saysOnlyTheUsersMoves(h);
            result.putString("stream", "VideoExplorationRegression: PASS\n");
        } catch (Throwable error) {
            result.putString("stream", "VideoExplorationRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (host != null) onMain(host::finish);
        }
        finish(status, result);
    }

    /** The seek bar and the time move with a playing video: a service hears of the seek bar only when its user moves it. */
    private void saysOnlyTheUsersMoves(HostActivity host) {
        List<String> said = Collections.synchronizedList(new ArrayList<>());
        getUiAutomation().setOnAccessibilityEventListener(event -> {
            int type = event.getEventType(), change = event.getContentChangeTypes();
            // What TalkBack speaks of a view it is on: the state's change (64), the text's, and before API 30 a selection.
            if (type == AccessibilityEvent.TYPE_VIEW_SELECTED || (type == AccessibilityEvent.TYPE_WINDOW_CONTENT_CHANGED
                    && (change & (64 | AccessibilityEvent.CONTENT_CHANGE_TYPE_TEXT)) != 0)) {
                said.add(event.getClassName() + " " + type + " " + change);
            }
        });
        Clock clock = new Clock();
        VideoControls[] controls = {null};
        onMain(() -> {
            controls[0] = new VideoControls(host, clock);
            FrameLayout.LayoutParams at = new FrameLayout.LayoutParams(-1, -2);
            at.topMargin = 1200;
            host.root.addView(controls[0], at);
        });
        SystemClock.sleep(1000);
        said.clear();
        SystemClock.sleep(2500);
        check(said.isEmpty(), "a playing video speaks: " + said);
        onMain(() -> seekBar(controls[0]).performAccessibilityAction(AccessibilityNodeInfo.ACTION_SCROLL_FORWARD, null));
        SystemClock.sleep(600);
        check(clock.sought > 0, "a service moves the seek bar");
        check(!said.isEmpty(), "a service's move of the seek bar is silent");
        SystemClock.sleep(1000);
        said.clear();
        clock.sought = 0;
        onMain(() -> seekBar(controls[0]).dispatchKeyEvent(
                new KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_DPAD_RIGHT)));
        SystemClock.sleep(600);
        check(clock.sought > 0, "an arrow key moves the seek bar");
        check(!said.isEmpty(), "an arrow key's move of the seek bar is silent");
        getUiAutomation().setOnAccessibilityEventListener(null);
    }

    private static SeekBar seekBar(ViewGroup in) {
        for (int i = 0; i < in.getChildCount(); i++) {
            View child = in.getChildAt(i);
            if (child instanceof SeekBar) return (SeekBar) child;
            SeekBar found = child instanceof ViewGroup ? seekBar((ViewGroup) child) : null;
            if (found != null) return found;
        }
        return null;
    }

    /** A player of a ten second video that plays from now on. */
    private static final class Clock implements MediaController.MediaPlayerControl {
        private final long start = SystemClock.uptimeMillis();
        volatile int sought;

        @Override public int getCurrentPosition() { return sought + (int) (SystemClock.uptimeMillis() - start) % 10000; }
        @Override public int getDuration() { return 20000; }
        @Override public boolean isPlaying() { return true; }
        @Override public void seekTo(int position) { sought = position; }
        @Override public void start() {}
        @Override public void pause() {}
        @Override public int getBufferPercentage() { return 0; }
        @Override public boolean canPause() { return true; }
        @Override public boolean canSeekBackward() { return true; }
        @Override public boolean canSeekForward() { return true; }
        @Override public int getAudioSessionId() { return 0; }
    }

    /** Touch exploration on or off, for this run alone. */
    private void explore(HostActivity host, boolean on) {
        UiAutomation automation = getUiAutomation();
        AccessibilityServiceInfo info = automation.getServiceInfo();
        int flag = AccessibilityServiceInfo.FLAG_REQUEST_TOUCH_EXPLORATION_MODE;
        info.flags = on ? info.flags | flag : info.flags & ~flag;
        automation.setServiceInfo(info);
        long deadline = SystemClock.uptimeMillis() + 5000;
        while (host.accessibility.isTouchExplorationEnabled() != on && SystemClock.uptimeMillis() < deadline) {
            SystemClock.sleep(20);
        }
        check(host.accessibility.isTouchExplorationEnabled() == on, "touch exploration did not turn " + (on ? "on" : "off"));
        waitForIdleSync();
    }

    private static int buttons(AccessibilityNodeInfo node) {
        if (node == null) return 0;
        int found = "android.widget.ImageButton".contentEquals(node.getClassName()) && node.isClickable()
                && node.getContentDescription() != null ? 1 : 0;
        for (int i = 0; i < node.getChildCount(); i++) found += buttons(node.getChild(i));
        return found;
    }

    private boolean shown(VideoBox video) {
        boolean[] shown = {false};
        onMain(() -> {
            for (int i = 0; i < video.getChildCount(); i++) {
                View child = video.getChildAt(i);
                if (child instanceof VideoControls) shown[0] = ((VideoControls) child).isShowing();
            }
        });
        return shown[0];
    }

    private static void check(boolean condition, String what) {
        if (!condition) throw new AssertionError("failed: " + what);
    }

    private void onMain(Runnable action) {
        AtomicReference<Throwable> failure = new AtomicReference<>();
        runOnMainSync(() -> { try { action.run(); } catch (Throwable error) { failure.set(error); } });
        if (failure.get() != null) throw new AssertionError(failure.get());
    }

    public static final class HostActivity extends Activity {
        NshView owner;
        FrameLayout root;
        AccessibilityManager accessibility;
        VideoBox before, after;

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            accessibility = getSystemService(AccessibilityManager.class);
            owner = new NshView(this);
            root = new FrameLayout(this);
            setContentView(root);
            before = video(1, 0);
        }

        /** A paused video with controls and no label, `top` points down. */
        VideoBox video(int id, int top) {
            float density = getResources().getDisplayMetrics().density;
            VideoBox video = new VideoBox(this, owner.mounter(), owner, id);
            FrameLayout.LayoutParams at = new FrameLayout.LayoutParams(Math.round(320 * density), Math.round(180 * density));
            at.topMargin = Math.round(top * density);
            root.addView(video, at);
            video.configure(null, null, true, true, 1, 1, false, 0, true, 0, 0);
            return video;
        }

        @Override protected void onDestroy() {
            if (owner != null) owner.destroy();
            super.onDestroy();
        }
    }
}
