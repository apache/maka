package com.longbridge.nsh;

import android.annotation.SuppressLint;
import android.content.Context;
import android.content.res.ColorStateList;
import android.content.res.Resources;
import android.graphics.Color;
import android.os.Bundle;
import android.os.SystemClock;
import android.text.format.DateUtils;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.accessibility.AccessibilityEvent;
import android.view.accessibility.AccessibilityManager;
import android.widget.ImageButton;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.MediaController;
import android.widget.SeekBar;
import android.widget.TextView;

/**
 * The control bar of a `<video>` with `controls`: rewind, play / pause, fast forward, and a seek bar between the time
 * and the duration, as {@link MediaController} has them. That one shows in a window of its own, which stays where it is
 * when the video scrolls; this is a view in the video, so it moves, clips and is covered with it.
 */
@SuppressLint("ViewConstructor")
final class VideoControls extends LinearLayout implements SeekBar.OnSeekBarChangeListener {
    /** How long they show after the last touch, and how far the buttons jump: `MediaController`'s. */
    private static final int TIMEOUT = 3000, REWIND = 5000, FORWARD = 15000;
    private static final int STEPS = 1000;
    /** How long after a screen reader's step the seek bar may send its event (before API 30 it sends it later). */
    private static final int STEPPED = 500;

    private final MediaController.MediaPlayerControl player;
    private final AccessibilityManager accessibility;
    private final LinearLayout buttons;
    private final ImageButton toggle;
    private final TextView time, duration;
    private final SeekBar seek;
    private boolean dragging;
    /** The seek bar follows the player: nothing the user did. */
    private boolean following;
    /** When a screen reader or a key last moved the seek bar. */
    private long steppedAt = -STEPPED;
    /** What the play / pause button shows, so an update that changes nothing sets nothing. */
    private boolean playing;
    private final Runnable hide = this::hide;
    private final Runnable tick = this::tick;
    private final AccessibilityManager.TouchExplorationStateChangeListener exploring = this::exploring;

    VideoControls(Context context, MediaController.MediaPlayerControl player) {
        super(context);
        this.player = player;
        accessibility = (AccessibilityManager) context.getSystemService(Context.ACCESSIBILITY_SERVICE);
        setOrientation(VERTICAL);
        // Time runs from left to right in every language, as in the platform's.
        setLayoutDirection(LAYOUT_DIRECTION_LTR);
        setBackgroundColor(0xcc000000);
        setVisibility(GONE);

        buttons = new LinearLayout(context);
        buttons.setGravity(Gravity.CENTER);
        button(buttons, android.R.drawable.ic_media_rew, "lockscreen_transport_rew_description", v -> jump(-REWIND));
        toggle = button(buttons, android.R.drawable.ic_media_play, "lockscreen_transport_play_description", v -> {
            if (player.isPlaying()) player.pause(); else player.start();
        });
        button(buttons, android.R.drawable.ic_media_ff, "lockscreen_transport_ffw_description", v -> jump(FORWARD));
        addView(buttons, new LayoutParams(LayoutParams.MATCH_PARENT, dp(48)));

        LinearLayout times = new LinearLayout(context);
        times.setGravity(Gravity.CENTER_VERTICAL);
        times.setPadding(dp(8), 0, dp(8), dp(4));
        time = label(times);
        seek = new SeekBar(context);
        seek.setMax(STEPS);
        ColorStateList white = ColorStateList.valueOf(Color.WHITE);
        seek.setThumbTintList(white);
        seek.setProgressTintList(white);
        seek.setProgressBackgroundTintList(white);
        seek.setOnSeekBarChangeListener(this);
        seek.setAccessibilityDelegate(quiet);
        seek.setOnKeyListener(this::stepping);
        times.addView(seek, new LayoutParams(0, LayoutParams.WRAP_CONTENT, 1));
        duration = label(times);
        addView(times, new LayoutParams(LayoutParams.MATCH_PARENT, dp(32)));
    }

    private ImageButton button(LinearLayout row, int icon, String description, OnClickListener click) {
        ImageButton b = new ImageButton(getContext());
        b.setImageResource(icon);
        b.setBackground(null);
        b.setPadding(0, 0, 0, 0);
        b.setScaleType(ImageView.ScaleType.CENTER_INSIDE);
        describe(b, description);
        // A screen reader's click, or a keyboard's, is no touch: it keeps the controls up here.
        b.setOnClickListener(v -> {
            click.onClick(v);
            stay();
        });
        row.addView(b, new LayoutParams(dp(64), LayoutParams.MATCH_PARENT));
        return b;
    }

    /** Labels a button with the system's own word for it, in the device's language. */
    private static void describe(View button, String name) {
        Resources system = Resources.getSystem();
        int id = system.getIdentifier(name, "string", "android");
        if (id != 0) button.setContentDescription(system.getString(id));
    }

    private TextView label(LinearLayout row) {
        TextView t = new TextView(getContext());
        t.setTextColor(Color.WHITE);
        t.setTextSize(12);
        t.setAccessibilityDelegate(QUIET_TEXT);
        row.addView(t, new LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT));
        return t;
    }

    private int dp(int points) {
        return Math.round(points * getResources().getDisplayMetrics().density);
    }

    /** Puts it along the bottom of a video of this size, the buttons smaller where they would not fit. */
    void place(int width, int height) {
        buttons.getLayoutParams().height = Math.max(0, Math.min(dp(48), height - dp(32)));
        for (int i = 0; i < buttons.getChildCount(); i++) {
            buttons.getChildAt(i).getLayoutParams().width = Math.min(dp(64), width / buttons.getChildCount());
        }
        buttons.requestLayout();
        measure(MeasureSpec.makeMeasureSpec(width, MeasureSpec.EXACTLY),
                MeasureSpec.makeMeasureSpec(0, MeasureSpec.UNSPECIFIED));
        Box.Frame f = Box.frame(this);
        f.left = 0;
        f.top = height - getMeasuredHeight();
        f.right = width;
        f.bottom = height;
        Box.place(this);
    }

    /** Takes it out of the view it is in: the video, or the one that clips the video's children. */
    void remove() {
        hide();
        ((ViewGroup) getParent()).removeView(this);
    }

    boolean isShowing() {
        return getVisibility() == VISIBLE;
    }

    void show() {
        setVisibility(VISIBLE);
        update();
        stay();
    }

    void hide() {
        removeCallbacks(hide);
        removeCallbacks(tick);
        setVisibility(GONE);
    }

    @Override
    protected void onAttachedToWindow() {
        super.onAttachedToWindow();
        accessibility.addTouchExplorationStateChangeListener(exploring);
        exploring(accessibility.isTouchExplorationEnabled());
    }

    @Override
    protected void onDetachedFromWindow() {
        accessibility.removeTouchExplorationStateChangeListener(exploring);
        super.onDetachedFromWindow();
    }

    /**
     * A screen reader has the controls up from the start: a video without a label is no stop of its own, so there would
     * be nothing to tap for them.
     */
    private void exploring(boolean on) {
        if (on) show();
        else if (isShowing()) stay();
    }

    /** Shows it for as long as from a first touch. With a screen reader on it stays: finding a button takes longer. */
    private void stay() {
        removeCallbacks(hide);
        if (!dragging && !accessibility.isTouchExplorationEnabled()) postDelayed(hide, TIMEOUT);
    }

    /** The player may have started, stopped or moved. */
    void update() {
        if (!isShowing()) return;
        if (player.isPlaying() != playing) {
            playing = !playing;
            toggle.setImageResource(playing ? android.R.drawable.ic_media_pause : android.R.drawable.ic_media_play);
            describe(toggle, "lockscreen_transport_" + (playing ? "pause" : "play") + "_description");
        }
        int length = player.getDuration();
        duration.setText(DateUtils.formatElapsedTime(Math.max(0, length) / 1000));
        // A live stream has no duration to seek in.
        seek.setEnabled(length > 0);
        if (!dragging) {
            int position = player.getCurrentPosition();
            time.setText(DateUtils.formatElapsedTime(position / 1000));
            following = true;
            seek.setProgress(length > 0 ? (int) ((long) position * STEPS / length) : 0);
            following = false;
        }
        removeCallbacks(tick);
        if (playing) postDelayed(tick, 250);
    }

    /**
     * Has a screen reader say where the seek bar goes only when its user moves it. While the video plays the bar moves
     * four times a second, and TalkBack on it would talk over the video without a pause.
     */
    private final AccessibilityDelegate quiet = new AccessibilityDelegate() {
        @Override
        public boolean performAccessibilityAction(View host, int action, Bundle args) {
            steppedAt = SystemClock.uptimeMillis();
            return super.performAccessibilityAction(host, action, args);
        }

        @Override
        public void sendAccessibilityEventUnchecked(View host, AccessibilityEvent event) {
            boolean moved = dragging || (!following && SystemClock.uptimeMillis() - steppedAt < STEPPED);
            if (!moved) {
                if (event.getEventType() == AccessibilityEvent.TYPE_VIEW_SELECTED) return;
                refreshOnly(event);
            }
            super.sendAccessibilityEventUnchecked(host, event);
        }
    };

    /** Notes an arrow key before the seek bar takes it: the bar sends its event before it calls its listener. */
    private boolean stepping(View bar, int key, KeyEvent event) {
        if (key == KeyEvent.KEYCODE_DPAD_LEFT || key == KeyEvent.KEYCODE_DPAD_RIGHT) {
            steppedAt = SystemClock.uptimeMillis();
        }
        return false;
    }

    /** The same for the time, whose text changes every second. */
    private static final AccessibilityDelegate QUIET_TEXT = new AccessibilityDelegate() {
        @Override
        public void sendAccessibilityEventUnchecked(View host, AccessibilityEvent event) {
            refreshOnly(event);
            super.sendAccessibilityEventUnchecked(host, event);
        }
    };

    /** Has services read the view of a content change again, and say nothing. */
    private static void refreshOnly(AccessibilityEvent event) {
        if (event.getEventType() != AccessibilityEvent.TYPE_WINDOW_CONTENT_CHANGED) return;
        event.setContentChangeTypes(AccessibilityEvent.CONTENT_CHANGE_TYPE_UNDEFINED);
    }

    private void tick() {
        update();
    }

    private void jump(int by) {
        int to = player.getCurrentPosition() + by;
        player.seekTo(Math.max(0, Math.min(to, player.getDuration())));
        update();
    }

    @Override
    public boolean dispatchTouchEvent(MotionEvent e) {
        stay();
        return super.dispatchTouchEvent(e);
    }

    /** A touch between the buttons is not one on the video, which hides it. */
    @SuppressLint("ClickableViewAccessibility")
    @Override
    public boolean onTouchEvent(MotionEvent e) {
        return true;
    }

    // --- SeekBar.OnSeekBarChangeListener ---------------------------------------

    @Override
    public void onStartTrackingTouch(SeekBar bar) {
        dragging = true;
        stay();
    }

    @Override
    public void onProgressChanged(SeekBar bar, int progress, boolean fromUser) {
        if (!fromUser) return;
        int to = (int) ((long) player.getDuration() * progress / STEPS);
        player.seekTo(to);
        time.setText(DateUtils.formatElapsedTime(to / 1000));
        stay();
    }

    @Override
    public void onStopTrackingTouch(SeekBar bar) {
        dragging = false;
        update();
        stay();
    }
}
