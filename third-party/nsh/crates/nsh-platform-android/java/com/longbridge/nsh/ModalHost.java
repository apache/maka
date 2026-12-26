package com.longbridge.nsh;

import android.animation.Animator;
import android.animation.AnimatorListenerAdapter;
import android.animation.ValueAnimator;
import android.annotation.SuppressLint;
import android.annotation.TargetApi;
import android.app.Dialog;
import android.content.Context;
import android.graphics.drawable.ColorDrawable;
import android.os.Build;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewTreeObserver;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.view.animation.DecelerateInterpolator;
import android.window.BackEvent;
import android.window.OnBackAnimationCallback;

/**
 * `<modal>`: content presented in its own dialog window over the app. The
 * core lays the content out at the size this window reports.
 */
final class ModalHost {
    final Mounter mounter;
    final int id;
    /** The modal's root view, placed by the core. */
    final Box root;
    private final Container container;
    /** This dialog window's shortcuts, raw keys, capture rules and Tab traversal. */
    private final KeyDispatch keys;
    private Dialog dialog;
    int animation; // 0 slide, 1 fade, 2 none
    /** `closeOnEscape`: the back button or a keyboard's Escape closes it here, then tells JS. */
    boolean closeOnEscape = true;
    /** The content reaches under the status bar (else it starts below). */
    private boolean translucent;
    private boolean closing;
    /** Predictive back: how far the running gesture has taken the content. */
    private final ModalBackPreview backPreview = new ModalBackPreview();
    /** A cancelled or completed gesture settling the content back to rest, while it runs. */
    private ValueAnimator backSettle;
    /** What the preview last wrote as each panel's translation, in `backPanels` order. */
    private float[] backWritten;
    /**
     * Ends the presentation or dismissal through the shader that runs (or
     * waits for its layout to start), or the entrance waiting for the
     * window's first frame, at once: the dialog settles where it ends and
     * its event goes out. Null while none does.
     */
    private Runnable ending;

    ModalHost(Context context, Mounter mounter, int id) {
        this.mounter = mounter;
        this.id = id;
        root = new Box(context, mounter, id);
        container = new Container(context);
        // Its dialog takes the focus from the activity's window: the app keeps it (`lifecycle()`).
        AppFocus.watch(container);
        keys = new KeyDispatch(mounter, container, id);
        container.content.addView(root);
        mirror(mounter.rtl);
    }

    /** Lays the modal's widgets out right to left (or not). */
    void mirror(boolean rtl) {
        container.setLayoutDirection(rtl ? View.LAYOUT_DIRECTION_RTL : View.LAYOUT_DIRECTION_LTR);
    }

    void setStatusBarTranslucent(boolean on) {
        if (translucent == on) return;
        translucent = on;
        container.requestLayout();
    }

    /** A density change changes dp sizes even when the pixels stay put. */
    void densityChanged() {
        container.reported = null;
        // Report after the host has published its new environment, and
        // request layout even if Android keeps the dialog's pixel bounds.
        container.requestLayout();
        container.post(container::report);
    }

    TouchTracker touches() {
        return container.touches;
    }

    boolean shown() {
        return dialog != null && !closing;
    }

    /** The shown dialog's window (its decor view), or null. */
    View window() {
        Window window = dialogWindow();
        return window == null ? null : window.getDecorView();
    }

    /** The shown dialog's window, or null. */
    Window dialogWindow() {
        return shown() && dialog.isShowing() ? dialog.getWindow() : null;
    }

    /** Holds focus after an input blurs, so this window still receives hardware keys. */
    void focusRoot() {
        container.requestFocus();
    }

    /** Whether `v` is a dialog's root, which holds its window's focus while no node does ({@link #focusRoot}). */
    static boolean isRoot(View v) {
        return v instanceof Container;
    }

    /**
     * What shows under the dialog window that `chain` (views from a window's
     * root down) starts at, bottom to top: the app's view, then the windows
     * of the dialogs shown under it ({@link Mounter#under}). Empty when the
     * chain is in no modal's window. A dialog's window holds none of them,
     * so a backdrop in it draws them itself ({@link Backdrop}).
     */
    static java.util.List<View> under(java.util.List<View> chain) {
        for (int i = 0; i < chain.size(); i++) {
            View v = chain.get(i);
            if (v instanceof Container) {
                ModalHost modal = ((Container) v).modal();
                return modal.mounter.under(modal);
            }
        }
        return java.util.Collections.emptyList();
    }

    void show() {
        if (dialog != null && !closing) return;
        // A dismissal through the shader still running ends first: its
        // window goes and `onDismiss` goes out before this one comes.
        finishChange();
        closing = false;
        away = false;
        awayFocus = null;
        present();
        Runnable animateIn = () -> {
            if (animation == 2) {
                mounter.event(id, Native.SHOW);
                return;
            }
            if (animation == 0) container.setTranslationY(container.getHeight());
            container.animate().alpha(1).translationY(0).setDuration(300)
                    .setInterpolator(new DecelerateInterpolator(1.5f))
                    .setListener(new AnimatorListenerAdapter() {
                        @Override
                        public void onAnimationEnd(Animator a) {
                            container.animate().setListener(null);
                            mounter.event(id, Native.SHOW);
                        }
                    }).start();
        };
        if (shaderIn(dialog, animateIn)) return;
        container.setAlpha(animation == 1 ? 0 : 1);
        enterOnFirstFrame(dialog, animateIn);
    }

    /**
     * Starts the entrance as the new dialog window's first frame is about to draw: laid out by then, so a slide
     * starts its height down, and the frame draws where the entrance starts. Posted, it ran after that frame, which
     * showed the dialog at rest first (#5263). Ended before that frame (dismissed, or the activity going), the
     * dialog shows at once and `onShow` goes out.
     */
    private void enterOnFirstFrame(Dialog d, Runnable animateIn) {
        android.view.ViewTreeObserver.OnPreDrawListener[] pending = new android.view.ViewTreeObserver.OnPreDrawListener[1];
        Runnable[] end = new Runnable[1];
        pending[0] = () -> {
            container.getViewTreeObserver().removeOnPreDrawListener(pending[0]);
            if (ending != end[0] || dialog != d || closing) return true;
            ending = null;
            animateIn.run();
            return true;
        };
        end[0] = () -> {
            container.getViewTreeObserver().removeOnPreDrawListener(pending[0]);
            container.setAlpha(1);
            container.setTranslationY(0);
            mounter.event(id, Native.SHOW);
        };
        ending = end[0];
        // Not drawn yet, the window hands out a floating observer, merged into its own as it is attached.
        container.getViewTreeObserver().addOnPreDrawListener(pending[0]);
    }

    /** Makes the dialog window and shows the content in it, without an animation. */
    private void present() {
        Context context = mounter.context;
        dialog = new Dialog(context, android.R.style.Theme_DeviceDefault_Light_NoActionBar) {
            /**
             * Android 13's dialog registers this as an {@code OnBackInvokedCallback}
             * of the default priority as it shows, after (so above) the
             * modal's own, and the window hands it every back press: key,
             * button and gesture. From Android 14 it is the system fallback,
             * under the modal's, and is not reached. Not cancelable, the
             * dialog would drop the press: it goes back as the modal's does.
             */
            @Override
            @SuppressWarnings("deprecation")
            public void onBackPressed() {
                backPressed();
            }

            /**
             * A keyboard's Escape that neither a view nor a shortcut in this
             * window took. Android's dialogs cancel on it only while they are
             * cancelable, which this one is not: it goes back as Back does.
             * A held key asks once, so its repeats leave a dialog under this
             * one alone.
             */
            @Override
            public boolean onKeyDown(int keyCode, KeyEvent event) {
                if (keyCode != KeyEvent.KEYCODE_ESCAPE || !event.hasNoModifiers()) return super.onKeyDown(keyCode, event);
                if (event.getRepeatCount() == 0) backPressed();
                return true;
            }
        };
        if (container.getParent() instanceof ViewGroup) ((ViewGroup) container.getParent()).removeView(container);
        dialog.setContentView(container);
        Window window = dialog.getWindow();
        if (window != null) {
            window.setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT);
            window.setBackgroundDrawable(new ColorDrawable(0));
            window.setWindowAnimations(0);
            window.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE);
            window.addFlags(WindowManager.LayoutParams.FLAG_DRAWS_SYSTEM_BAR_BACKGROUNDS);
            SystemUi.matchSecure(mounter.host, window);
            if (!WindowSetup.systemDrawsEdgeToEdge(Build.VERSION.SDK_INT, context.getApplicationInfo().targetSdkVersion)) {
                LegacySystemBars.edgeToEdge(window);
            }
            // With three-button navigation the system lays a translucent scrim
            // over a transparent navigation bar (API 29+): a grey band across
            // the bottom of the app's popup, which reaches under the bar.
            if (Build.VERSION.SDK_INT >= 29) window.setNavigationBarContrastEnforced(false);
        }
        // No background of NSH's own: the app's popup (and backdrop) has its look.
        container.setBackgroundColor(0);
        dialog.setCancelable(false);
        backKeyDown = false;
        dialog.setOnKeyListener((d, keyCode, event) -> backKey(event));
        if (Build.VERSION.SDK_INT >= 34) {
            dialog.getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT, new ModalBack());
        } else if (Build.VERSION.SDK_INT >= 33) {
            dialog.getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT, this::backPressed);
        }
        resetBackTransform();
        dialog.show();
        // The dialog's own root takes the fallback focus (its id is the modal's).
        if (!container.hasFocus()) container.requestFocus();
        container.post(() -> {
            if (closing || dialog == null) return;
            if (container.findFocus() == null) container.requestFocus();
        });
        matchSystemBars(window);
    }

    /**
     * The dialog window went with the activity ({@link Mounter#leaveWindows}), the modal still shown: the activity
     * made again shows it again ({@link #enterWindow}).
     */
    private boolean away;
    /** The view focused in the dialog as it went. */
    private View awayFocus;

    /**
     * The activity goes for a configuration change: the dialog window, which is the activity's, goes now, its content
     * kept as it is for the one made again ({@link #enterWindow}). A presentation or dismissal under way ends first,
     * with its event. The view's destruction takes the window the same way ({@link Mounter#closeModals}), for good.
     */
    void leaveWindow() {
        if (dialog == null) return;
        finishChange();
        // Ends its own animation where it is going: `onShow` goes out, or the dismissed dialog goes.
        container.animate().cancel();
        cancelBackSettle();
        if (dialog == null || closing) return;
        container.setAlpha(1);
        container.setTranslationY(0);
        resetBackTransform();
        awayFocus = container.findFocus();
        keys.focusLost();
        if (mounter.handle() != 0) Native.keyReset(mounter.handle());
        Dialog d = dialog;
        dialog = null;
        away = true;
        d.dismiss();
        if (container.getParent() instanceof ViewGroup) ((ViewGroup) container.getParent()).removeView(container);
    }

    /** Shows the dialog again over the activity made again ({@link #leaveWindow}), its focus where it was. */
    void enterWindow() {
        if (!away) return;
        away = false;
        present();
        View focus = awayFocus;
        awayFocus = null;
        if (focus != null && focus != container && isAncestor(container, focus)) focus.requestFocus();
    }

    /** The view focused in the dialog, else null. */
    View focus() {
        return container.findFocus();
    }

    private static boolean isAncestor(View ancestor, View view) {
        for (android.view.ViewParent p = view.getParent(); p != null; p = p.getParent()) {
            if (p == ancestor) return true;
        }
        return false;
    }

    /**
     * Whether the dialog comes and goes through its `transitionShader` (not
     * when the user asks for less motion: {@link NavTransition#wanted}).
     */
    private boolean throughShader() {
        return NavTransition.wanted(mounter, id);
    }

    /** Ends the change through the shader that runs (or waits to start) at once. */
    private void finishChange() {
        Runnable end = ending;
        ending = null;
        if (end != null) end.run();
    }

    /**
     * The dialog comes through its shader once laid out, from the app to the
     * app under it (`animateIn` where it cannot, or where no frame came back
     * by its end); false without one.
     */
    private boolean shaderIn(Dialog d, Runnable animateIn) {
        if (!throughShader()) return false;
        // Its first frame shows the dialog; until then the app shows alone.
        container.setAlpha(0);
        // Laid out by then: started at once, the next frame draws where the entrance starts (#5263).
        Runnable own = () -> {
            container.setAlpha(animation == 1 ? 0 : 1);
            animateIn.run();
        };
        Runnable presented = () -> {
            container.setAlpha(1);
            mounter.event(id, Native.SHOW);
        };
        android.view.ViewTreeObserver.OnPreDrawListener[] pending = new android.view.ViewTreeObserver.OnPreDrawListener[1];
        pending[0] = () -> {
            container.getViewTreeObserver().removeOnPreDrawListener(pending[0]);
            Window window = d.getWindow();
            if (ending == null || dialog != d || closing || window == null) return true;
            ending = null;
            NavTransition t = NavTransition.start(mounter, (ViewGroup) window.getDecorView(), id, id,
                    new View[] {mounter.host}, new View[] {mounter.host, container}, false, () -> {}, () -> {
                        ending = null;
                        presented.run();
                    }, () -> {
                        ending = null;
                        own.run();
                    });
            if (t == null) own.run();
            else ending = t::finish;
            return true;
        };
        // Dismissed before it started: it shows at once, then goes.
        ending = () -> {
            container.getViewTreeObserver().removeOnPreDrawListener(pending[0]);
            presented.run();
        };
        container.getViewTreeObserver().addOnPreDrawListener(pending[0]);
        return true;
    }

    /**
     * The status bar while the dialog is up: its window's, which the bar
     * follows over the activity's (`Command::StatusBar`; the topmost page's
     * or dialog's `statusBar`).
     */
    void statusBar(int style, boolean hidden, boolean night) {
        if (dialog != null && !closing) SystemUi.statusBar(dialog.getWindow(), style, hidden, night);
    }

    /** The dialog's bar icons as the activity's again (they changed with the appearance), then its status bar. */
    void systemBars(int style, boolean hidden, boolean night) {
        if (dialog == null || closing) return;
        matchSystemBars(dialog.getWindow());
        statusBar(style, hidden, night);
    }

    /** The dialog's bar icons as the activity's, and its navigation bar hidden where the app's window hides it. */
    private void matchSystemBars(Window window) {
        android.app.Activity activity = SystemUi.activity(mounter.context);
        if (window == null || activity == null) return;
        SystemUi.matchNavigationBar(mounter.host, window);
        if (Build.VERSION.SDK_INT >= 30) {
            android.view.WindowInsetsController from = activity.getWindow().getInsetsController();
            android.view.WindowInsetsController to = window.getInsetsController();
            if (from == null || to == null) return;
            int mask = android.view.WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                    | android.view.WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
            to.setSystemBarsAppearance(from.getSystemBarsAppearance() & mask, mask);
        } else {
            int mask = LegacySystemBars.LIGHT_BARS;
            int own = LegacySystemBars.lightBars(activity.getWindow().getDecorView(), mask);
            LegacySystemBars.setLightBars(window.getDecorView(), own, mask);
        }
    }

    /** The back key's press came down to this dialog (its release goes back). */
    private boolean backKeyDown;

    /**
     * The back key, as the dialog's window hands it to its key listener: the
     * dialog takes every Back event, and a press goes back on its release.
     * With an {@code OnBackInvokedCallback} in effect the window turns that
     * release into the callback ({@link #backPressed}, through the dialog's
     * own {@code onBackPressed} on Android 13), and Android 15 QPR1
     * to 16 still send the key-up after it, marked cancelled: only a key-up
     * whose down came here and that is not cancelled goes back, so one
     * press is reported once, as {@code NshView} does for the activity.
     */
    private boolean backKey(KeyEvent e) {
        if (e.getKeyCode() != KeyEvent.KEYCODE_BACK) return false;
        if (e.getAction() == KeyEvent.ACTION_DOWN) {
            if (e.getRepeatCount() == 0) backKeyDown = true;
        } else if (e.getAction() == KeyEvent.ACTION_UP) {
            boolean press = backKeyDown && !e.isCanceled();
            backKeyDown = false;
            if (press) backPressed();
        }
        return true;
    }

    /**
     * The back button, or a keyboard's Escape. Answered from `closeOnEscape`, not
     * by asking JS: close here (reported as `RequestClose` with reason
     * `cancel`, then `Dismiss` when gone), or only report it (`open`
     * decides).
     */
    void backPressed() {
        backKeyDown = false;
        if (closing) return;
        // A page in full screen (in this dialog's window, as a rule) leaves it first, as in the activity.
        if (mounter.leaveWebFullScreen()) return;
        mounter.requestClose(id, "cancel");
        if (closeOnEscape) {
            dismiss();
            mounter.modalClosed(this);
        }
    }

    /**
     * Predictive back (Android 14+): the gesture that will ask this dialog
     * to close follows the finger first: the panel slides down and shrinks
     * a little while it runs ({@link ModalBackPreview}; the backdrop behind
     * it stays put), settles back when the gesture is cancelled, and on
     * completion hands over to {@link #backPressed} — the close, or the
     * panel's own exit under it, carries on from where the gesture left it.
     * With the animators off (less motion) nothing moves, and the press
     * still runs on completion; below Android 14 the plain callback in
     * {@link #present} runs the press at once, as before.
     */
    @TargetApi(34)
    private final class ModalBack implements OnBackAnimationCallback {
        @Override
        public void onBackStarted(BackEvent event) {
            cancelBackSettle();
            applyBackPreview(event.getProgress());
        }

        @Override
        public void onBackProgressed(BackEvent event) {
            applyBackPreview(event.getProgress());
        }

        @Override
        public void onBackCancelled() {
            settleBackPreview();
        }

        @Override
        public void onBackInvoked() {
            backPressed();
            // Closing now (closeOnEscape): dismiss owns the exit, the settle
            // returns at once and present() resets the preview next show.
            settleBackPreview();
        }
    }

    /** The running gesture at `progress`: the content follows it. */
    private void applyBackPreview(float progress) {
        if (dialog == null || closing || !ValueAnimator.areAnimatorsEnabled()) return;
        backPreview.follow(progress);
        applyBackTransform();
    }

    /**
     * The modal root's panel views: the presented layers after the
     * full-bounds backdrop behind them (see {@link ModalBackPreview#panels}).
     * Empty before layout, and when the only child is ambiguous.
     */
    private java.util.List<View> backPanels() {
        java.util.List<View> panels = new java.util.ArrayList<>();
        if (root.getWidth() <= 0) return panels;
        boolean[] fullBounds = new boolean[root.getChildCount()];
        for (int i = 0; i < fullBounds.length; i++) {
            View child = root.getChildAt(i);
            fullBounds[i] = child.getLeft() <= 0 && child.getTop() <= 0
                    && child.getRight() >= root.getWidth()
                    && child.getBottom() >= root.getHeight();
        }
        boolean[] panelFlags = ModalBackPreview.panels(fullBounds);
        for (int i = 0; i < panelFlags.length; i++) {
            if (panelFlags[i]) panels.add(root.getChildAt(i));
        }
        return panels;
    }

    /** Puts each panel where the preview's follow puts it, about its bottom edge. */
    private void applyBackTransform() {
        boolean fade = animation == 1;
        float density = container.getResources().getDisplayMetrics().density;
        float translationY = backPreview.translationY(density, fade);
        float scale = backPreview.scale(fade);
        float alpha = backPreview.alpha();
        java.util.List<View> panels = backPanels();
        backWritten = new float[panels.size()];
        for (int i = 0; i < panels.size(); i++) {
            View panel = panels.get(i);
            if (panel.getWidth() > 0) {
                panel.setPivotX(panel.getWidth() / 2f);
                panel.setPivotY(panel.getHeight());
            }
            panel.setTranslationY(translationY);
            backWritten[i] = translationY;
            panel.setScaleX(scale);
            panel.setScaleY(scale);
            panel.setAlpha(alpha);
        }
    }

    /** A cancelled or completed gesture: the panels settle back to rest. */
    private void settleBackPreview() {
        if (dialog == null || closing) return;
        if (backPreview.atRest() || !ValueAnimator.areAnimatorsEnabled()) {
            resetBackTransform();
            return;
        }
        cancelBackSettle();
        backSettle = ValueAnimator.ofFloat(backPreview.eased(), 0f);
        backSettle.setDuration(200);
        backSettle.addUpdateListener(a -> {
            backPreview.setEased((float) a.getAnimatedValue());
            if (backTakenOver()) {
                a.cancel();
                return;
            }
            applyBackTransform();
        });
        backSettle.addListener(new AnimatorListenerAdapter() {
            @Override
            public void onAnimationEnd(Animator a) {
                backSettle = null;
                if (dialog != null && !closing) resetBackTransform();
            }

            @Override
            public void onAnimationCancel(Animator a) {
                backSettle = null;
            }
        });
        backSettle.start();
    }

    /**
     * Whether the core's animation driver has written a panel since the
     * preview last did: its exit (or entrance) owns the panel's animated
     * properties from there, and the settle must not write over them.
     */
    private boolean backTakenOver() {
        if (backWritten == null) return false;
        java.util.List<View> panels = backPanels();
        if (panels.size() != backWritten.length) return true;
        for (int i = 0; i < panels.size(); i++) {
            if (panels.get(i).getTranslationY() != backWritten[i]) return true;
        }
        return false;
    }

    private void cancelBackSettle() {
        if (backSettle != null) {
            backSettle.cancel();
            backSettle = null;
        }
    }

    /** Every panel at rest at once: no follow, no settle. */
    private void resetBackTransform() {
        cancelBackSettle();
        backPreview.reset();
        for (View panel : backPanels()) {
            panel.setTranslationY(0);
            panel.setScaleX(1);
            panel.setScaleY(1);
            panel.setAlpha(1);
        }
    }

    void dismiss() {
        if (dialog == null || closing) return;
        // A presentation through the shader still running ends first: the
        // dialog shows and `onShow` goes out before it goes.
        finishChange();
        closing = true;
        cancelBackSettle();
        keys.focusLost();
        if (mounter.handle() != 0) Native.keyReset(mounter.handle());
        // Its keyboard hides with it, not once the dialog's window is gone.
        mounter.hideKeyboardIn(container);
        // The inset this window reported goes back to the activity, which
        // learns about its own keyboard again the next time it shows one.
        mounter.host.keyboardFromModal(0);
        Dialog d = dialog;
        Runnable done = () -> {
            d.dismiss();
            if (dialog == d) dialog = null;
            closing = false;
            mounter.event(id, Native.DISMISS);
        };
        Window window = d.getWindow();
        NavTransition t = throughShader() && window != null
                ? NavTransition.start(mounter, (ViewGroup) window.getDecorView(), id, id,
                        new View[] {mounter.host}, new View[] {mounter.host, container}, true,
                        () -> container.setAlpha(0), () -> {
                            ending = null;
                            done.run();
                        }, () -> {
                            ending = null;
                            animateOut(done);
                        })
                : null;
        if (t != null) {
            ending = t::finish;
            return;
        }
        animateOut(done);
    }

    /** The dialog goes with its own animation, then `done`. */
    private void animateOut(Runnable done) {
        if (animation == 2) {
            done.run();
            return;
        }
        container.animate()
                .alpha(animation == 1 ? 0 : 1)
                .translationY(animation == 0 ? container.getHeight() : 0)
                .setDuration(250)
                .setListener(new AnimatorListenerAdapter() {
                    @Override
                    public void onAnimationEnd(Animator a) {
                        container.animate().setListener(null);
                        done.run();
                    }
                }).start();
    }

    /** Reports the window's size and insets: the content is laid out at them. */
    @SuppressLint("ViewConstructor")
    private final class Container extends ViewGroup {
        private int[] reported;
        private int reportedWidth, reportedHeight;

        private final TouchTracker touches;

        ModalHost modal() {
            return ModalHost.this;
        }

        Container(Context context) {
            super(context);
            setFocusable(true);
            setFocusableInTouchMode(true);
            setDescendantFocusability(FOCUS_BEFORE_DESCENDANTS);
            if (Build.VERSION.SDK_INT >= 26) setDefaultFocusHighlightEnabled(false);
            // Holds the focus as `NshView` does, out of screen readers' tree for the same reason.
            setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
            touches = new TouchTracker(mounter, this);
            mounter.touchTrackers.add(touches);
            // The core places the root (`Box.place`) inside it.
            content = new ViewGroup(context) {
                @Override
                protected void onMeasure(int widthSpec, int heightSpec) {
                    setMeasuredDimension(MeasureSpec.getSize(widthSpec), MeasureSpec.getSize(heightSpec));
                    Box.Frame f = Box.frame(root);
                    root.measure(MeasureSpec.makeMeasureSpec(f.right - f.left, MeasureSpec.EXACTLY),
                            MeasureSpec.makeMeasureSpec(f.bottom - f.top, MeasureSpec.EXACTLY));
                }

                @Override
                protected void onLayout(boolean changed, int l, int t, int r, int b) {
                    Box.Frame f = Box.frame(root);
                    root.layout(f.left, f.top, f.right, f.bottom);
                }
            };
            addView(content);
        }

        /** An animated frame's report goes no further ({@link Mounter#animating}): the root's. */
        @Override
        public void notifySubtreeAccessibilityStateChanged(View child, View source, int changeType) {
            if (!mounter.holdsReport(source)) super.notifySubtreeAccessibilityStateChanged(child, source, changeType);
        }

        @Override
        public boolean dispatchTouchEvent(android.view.MotionEvent e) {
            if (mounter.contextClick(this, e)) return true;
            android.view.MotionEvent t = mounter.keyboardTap(e);
            boolean tracking = touches.onTouch(t);
            boolean handled = super.dispatchTouchEvent(t) || tracking || mounter.followsGesture();
            if (t != e) t.recycle();
            return handled;
        }

        /** As {@link NshView#dispatchGenericMotionEvent}. */
        @Override
        public boolean dispatchGenericMotionEvent(android.view.MotionEvent e) {
            if (mounter.wheel(this, e)) return true;
            boolean handled = super.dispatchGenericMotionEvent(e);
            mounter.wheelDispatched(e, handled);
            return handled;
        }

        @Override
        public boolean dispatchKeyEvent(KeyEvent e) {
            return keys.dispatchKeyEvent(e) || super.dispatchKeyEvent(e) || keys.scroll(e);
        }

        @Override
        public boolean dispatchKeyShortcutEvent(KeyEvent e) {
            return keys.dispatchKeyShortcutEvent(e) || super.dispatchKeyShortcutEvent(e) || mounter.selectionShortcut(e);
        }

        @Override
        public void onWindowFocusChanged(boolean hasWindowFocus) {
            super.onWindowFocusChanged(hasWindowFocus);
            if (!hasWindowFocus) {
                keys.focusLost();
                if (mounter.handle() != 0) Native.keyReset(mounter.handle());
            } else if (findFocus() == null) {
                requestFocus();
            }
        }

        /**
         * A tap clears a focus not focusable in touch mode and leaves the
         * dialog's window without one; the first key after it leaves touch
         * mode, and this takes the focus back before `ViewRootImpl` would
         * pick a default one and consume the key ({@code NshView}'s
         * listener, for its window), so an arrow reaches {@link KeyDispatch}.
         */
        private final ViewTreeObserver.OnTouchModeChangeListener keyboardFocus = inTouchMode -> {
            if (!inTouchMode && hasWindowFocus() && getRootView().findFocus() == null) requestFocus();
        };

        @Override
        protected void onAttachedToWindow() {
            super.onAttachedToWindow();
            getViewTreeObserver().addOnTouchModeChangeListener(keyboardFocus);
        }

        @Override
        protected void onDetachedFromWindow() {
            getViewTreeObserver().removeOnTouchModeChangeListener(keyboardFocus);
            super.onDetachedFromWindow();
        }

        /** Holds the root where the content starts (below the status bar unless translucent). */
        final ViewGroup content;

        @Override
        protected void onMeasure(int widthSpec, int heightSpec) {
            int w = MeasureSpec.getSize(widthSpec), h = MeasureSpec.getSize(heightSpec);
            setMeasuredDimension(w, h);
            content.measure(MeasureSpec.makeMeasureSpec(w, MeasureSpec.EXACTLY),
                    MeasureSpec.makeMeasureSpec(Math.max(0, h - statusBar()), MeasureSpec.EXACTLY));
        }

        /** The status bar's height when the content starts below it. */
        private int statusBar() {
            if (translucent) return 0;
            WindowInsets insets = getRootWindowInsets();
            if (insets == null) return 0;
            return Build.VERSION.SDK_INT >= 30 ? insets.getInsets(WindowInsets.Type.statusBars()).top
                    : insets.getSystemWindowInsetTop();
        }

        @Override
        protected void onLayout(boolean changed, int l, int t, int r, int b) {
            content.layout(0, statusBar(), r - l, b - t);
            report();
        }

        private int keyboard;

        @Override
        public WindowInsets onApplyWindowInsets(WindowInsets insets) {
            int ime = mounter.keyboardHeight(this, insets);
            if (ime != keyboard) {
                keyboard = ime;
                int[] at = new int[2];
                getLocationOnScreen(at);
                mounter.keyboard(ime > 0 ? at[1] + getHeight() - ime : Integer.MAX_VALUE);
                // A dialog is its own window, so from Android 11 on the
                // activity's keyboard-inset env never sees this keyboard: the
                // app inside the dialog reads `env(keyboard-inset-height)` as
                // zero and lays its fields out under the keys. Report it from
                // the window that actually holds the focus, then let go of the
                // report when the dialog closes.
                mounter.host.keyboardFromModal(ime);
                // Shrink / grow the modal's layout area above the IME (see report).
                requestLayout();
            }
            report();
            return super.onApplyWindowInsets(insets);
        }

        private void report() {
            int width = getWidth();
            if (width == 0) return;
            int[] edges = SafeInsets.from(this, getRootWindowInsets());
            int below = statusBar();
            edges[0] = SafeInsets.modalTop(edges[0], below);
            // The root keeps the window's whole height: the keyboard is the
            // app's to lay out around, through `env(keyboard-inset-height)`
            // (reported by `keyboardFromModal`). Shrinking here as well would
            // lift everything that already pads for the keyboard a second time.
            int height = Math.max(0, getHeight() - below);
            if (width == reportedWidth && height == reportedHeight && java.util.Arrays.equals(edges, reported)) return;
            reported = edges;
            reportedWidth = width;
            reportedHeight = height;
            float d = mounter.density;
            mounter.rootSize(id, width / d, height / d, edges[0] / d, edges[1] / d, edges[2] / d, edges[3] / d);
        }
    }
}
