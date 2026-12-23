package com.longbridge.nsh;

import android.annotation.TargetApi;
import android.os.Build;
import android.window.BackEvent;
import android.window.OnBackAnimationCallback;
import android.window.OnBackInvokedCallback;

/**
 * Back callbacks for Android 13+ (only loaded there). On Android 14+ the
 * top screen follows the back gesture (predictive back), or the app does
 * when it listens to the gesture's steps.
 */
final class BackCallbacks {
    private BackCallbacks() {}

    static Object create(NshView view, Mounter mounter) {
        if (Build.VERSION.SDK_INT >= 34) return new Animated(view, mounter);
        return (OnBackInvokedCallback) view::handleBack;
    }

    @TargetApi(34)
    private static final class Animated implements OnBackAnimationCallback {
        private final NshView view;
        private final Mounter mounter;
        private StackBox stack;
        /** The app follows the gesture under way ({@code BackHandler.on("progress")}). */
        private boolean following;
        private String edge;
        private float progress;

        Animated(NshView view, Mounter mounter) {
            this.view = view;
            this.mounter = mounter;
        }

        @Override
        public void onBackStarted(BackEvent event) {
            following = mounter.followsBack();
            if (following) {
                // The app moves its own views with the finger; a stack
                // previewing its pop under them would move twice.
                edge = edge(event);
                progress = event.getProgress();
                mounter.backProgress("start", progress, edge);
                stack = null;
                return;
            }
            // Only a pop follows the finger; modals and the app's listeners
            // (they hear the button before the stack) decide on release.
            stack = mounter.wantsBack() ? mounter.backStack() : null;
            if (stack != null && !mounter.hasShownModal() && !mounter.hasFullScreenWeb() && !mounter.hasSelection() && !mounter.listensToBack() && stack.canSwipe()) {
                stack.backStarted();
            } else {
                stack = null;
            }
        }

        @Override
        public void onBackProgressed(BackEvent event) {
            if (following) {
                progress = event.getProgress();
                mounter.backProgress("move", progress, edge);
            } else if (stack != null) {
                stack.backProgressed(event.getProgress());
            }
        }

        @Override
        public void onBackCancelled() {
            if (following) mounter.backProgress("cancel", progress, edge);
            following = false;
            if (stack != null) stack.backCancelled();
            stack = null;
            // A cancelled back key: its press is forgotten here, before a
            // cancelled key-up may follow (Android 15 QPR1 to 16).
            view.backCancelled();
        }

        @Override
        public void onBackInvoked() {
            // The step before the press, so the app sees its gesture end
            // and then hears the press.
            if (following) mounter.backProgress("end", progress, edge);
            following = false;
            StackBox popping = stack;
            stack = null;
            if (popping != null && popping.backInvoked()) {
                // The app already took the page out during the gesture: the
                // gesture only ends that pop, it pops nothing more. A held
                // Back's release still reaches the focused view.
                view.releaseBack();
                return;
            }
            view.handleBack();
            // The press went elsewhere (a modal shown meanwhile, the app's
            // listener) or the page keeps the user: the preview goes back.
            if (popping != null) popping.backCancelled();
        }

        /** The edge of the screen the swipe started at, or null. */
        private static String edge(BackEvent event) {
            switch (event.getSwipeEdge()) {
                case BackEvent.EDGE_LEFT:
                    return "left";
                case BackEvent.EDGE_RIGHT:
                    return "right";
                default:
                    return null;
            }
        }
    }
}
