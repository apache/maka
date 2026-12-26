package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.graphics.RectF;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.SystemClock;
import android.view.PixelCopy;
import android.view.View;
import android.widget.FrameLayout;
import java.io.File;
import java.io.FileOutputStream;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.BooleanSupplier;

/**
 * The heroes of an `animation="shared"` page fly back into the views they came from while the stack pops the page
 * itself: with the back gesture's progress (the page fading with the finger), on from where the finger let go, back
 * onto the page when the gesture is given up, and with the back button. The real views stay hidden meanwhile, so
 * nothing shows twice, whatever alpha the mounter sets on them. Before, the page slid 40% with the finger and the
 * hero with it, jumped back into place when the finger let go and faded, and the core moved the source again only
 * after the app took the page out.
 *
 * <p>Each way a pop ends is checked for what the core hears: the signal, then the page's dismissal, once each, after
 * a flight the stack made itself; nothing after a cancel or the app's own pop; the dismissal alone where nothing
 * flies. So are the ways a gesture or flight is cut short: the app changing the stack again, a release that pops
 * nothing, the stack leaving the window, the app deleting the page (or a stack in it) while it still shows leaving.
 */
public final class HeroFlightRegression extends Instrumentation {
    private static final int STACK = 2, LIST = 3, PAGE = 4, DETAIL = 5;
    /**
     * On the list: the sources. C lies below the stack's bottom; E lies outside the box with `overflow: hidden`
     * that holds it ({@link #CLIP_E}); F is the first row of a list scrolled past it ({@link #SCROLL_F}).
     */
    private static final int SOURCE_A = 10, SOURCE_B = 11, SOURCE_C = 12, SOURCE_D = 13, SOURCE_E = 14,
            SOURCE_F = 15, SOURCE_G = 16, SOURCE_H = 17, CLIP_E = 18, SCROLL_F = 19;
    /** On the page: the heroes. D shows its content scrolled ({@link #CHILD_D}); H lies in G. */
    private static final int HERO_A = 20, HERO_B = 21, HERO_C = 22, HERO_D = 23, HERO_E = 24, HERO_F = 25,
            HERO_G = 26, HERO_H = 27, CHILD_D = 28;
    /** On the plain page: a view. A stack the app nests in a page ({@link #nestedStackInDeletedPage}). */
    private static final int DETAIL_BOX = 29, INNER_STACK = 30, VIDEO = 31;
    /** The inner stack's pages and the hero it flies between them ({@link #innerFlightInDeletedPage}). */
    private static final int INNER_LOWER = 32, INNER_UPPER = 33, INNER_SOURCE = 34, INNER_HERO = 35;
    private static final int WEB = 36, COMPONENT = 37;
    /**
     * The views {@link #manyInDeletedPage} deletes: {@link #MANY_COUNT} components from {@link #MANY} on, then a web
     * view; and those {@link #unseenInDeletedPage} does, with what holds them.
     */
    private static final int MANY = 40, MANY_COUNT = 20, MANY_WEB = 60, CLIPPER = 61, SCROLLER = 62,
            OUT_OF_WINDOW = 63, CLIPPED = 64, SCROLLED = 65, HALF_SHOWN = 66;
    /**
     * The views {@link #texturedInDeletedPage} deletes: {@link #TEXTURED_COUNT} components from {@link #TEXTURED} on,
     * one more in the next frame, two web views from {@link #TEXTURED_WEB} on, and {@link #PLAIN_COUNT} components
     * without texture views from {@link #PLAIN} on.
     */
    private static final int TEXTURED = 70, TEXTURED_COUNT = 25, TEXTURED_WEB = 96, PLAIN = 110, PLAIN_COUNT = 10;
    /** The components {@link #transformedInDeletedPage} deletes, and the boxes moving, scaling and turning them. */
    private static final int MOVED = 98, SCALED = 99, TURNED = 100, MOVER = 101, SCALER = 102, TURNER = 103;
    /** The heroes {@link #heroesFrozenInFlight} deletes: a web view, a component, and a box holding a component. */
    private static final int HERO_WEB = 104, HERO_COMPONENT = 105, HERO_HOLDER = 106, HERO_NESTED = 107;
    /**
     * The components {@link #wallInDeletedPage} deletes: a page-sized one showing {@link #WALL_SIDE} squared texture
     * views, and a small one showing one.
     */
    private static final int WALL = 120, WALL_SIDE = 3, WALL_SMALL = 121;
    /** What {@link #transparentInDeletedPage} deletes: a page-sized web view it shows transparent, and a component. */
    private static final int CLEAR_WEB = 122, CLEAR_SHOWN = 123;
    /** The component {@link #takenDownWithItsBatch} deletes. */
    private static final int DROPPED = 124;
    /** How a pop comes while its page's push still runs ({@link #poppedDuringPush}). */
    private static final int BY_BUTTON = 0, BY_APP_BACK = 1, BY_APP_ROUTES = 2, BY_GESTURE = 3;
    private static final int BLUE = 0xff1e88e5, YELLOW = 0xfffdd835, MAGENTA = 0xffd81b60, GREEN = 0xff43a047,
            PURPLE = 0xff8e24aa, ORANGE = 0xfffb8c00;
    /** The links the page has by default: A and B fly, C's source does not show. */
    private static final int[] LINKS = {
        HERO_A, SOURCE_A, 0, 0, 0,
        HERO_B, SOURCE_B, 1, 1, 2,
        HERO_C, SOURCE_C, 0, 2, 2,
    };
    private HostActivity host;
    private HandlerThread copies;
    private File frames;
    /** What each frame drawn while a released pop went on showed: the page's alpha and offset, hero A's bounds. */
    private final StringBuilder releaseFrames = new StringBuilder();

    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        List<String> passed = new ArrayList<>();
        copies = new HandlerThread("pixel copies");
        copies.start();
        try {
            frames = getTargetContext().getExternalFilesDir(null);
            Intent intent = new Intent(getTargetContext(), HostActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            host = (HostActivity) startActivitySync(intent);
            await(() -> host.stack.getWidth() > 0);
            onMain(host::build);
            waitForIdleSync();
            routes(LIST);
            settled(LIST);

            midGesture();
            passed.add("mid gesture");
            cancelled();
            passed.add("cancel");
            released();
            passed.add("release");
            backButton();
            passed.add("back button");
            appPopsDuringBackButtonFlight();
            passed.add("app pops the page while the back button's flight runs");
            appPopsDuringGesture(false);
            passed.add("app pops during the gesture, finger gives up");
            appPopsDuringGesture(true);
            passed.add("app pops during the gesture, finger lets go");
            appPopsFurtherDuringGesture();
            passed.add("app pops two pages during the gesture");
            appChangesDeeperPagesDuringGesture();
            passed.add("app changes the pages under the gesture's");
            appChangesAgainAfterTakingTheDraggedPage();
            passed.add("app changes the stack again after taking the dragged page out");
            appGoesBackAfterTakingTheDraggedPage();
            passed.add("app goes back after taking the dragged page out");
            appBringsTheDraggedPageBack();
            passed.add("app brings the dragged page back on top");
            appTakesTheDraggedPageAgain();
            passed.add("app brings the dragged page back, then takes it out again");
            appGoesBackThenBringsTheDraggedPageBack();
            passed.add("app goes back, then brings the dragged page back");
            releasedThroughCallbacks();
            passed.add("a release through the back callback pops one page");
            appGoesBackDuringTheGesture();
            passed.add("app goes back during the gesture");
            appPushesDuringTheGesture(false);
            passed.add("app pushes a page during the gesture");
            appPushesDuringTheGesture(true);
            passed.add("app pushes a page after bringing the dragged page back");
            appPopsAfterEndingTheGesture();
            passed.add("app pops the dragged page after its change ended the gesture");
            pageWithoutHeroes();
            passed.add("a page without heroes is dismissed at once");
            twoPopsInARow();
            passed.add("two pops in a row");
            poppedDuringPush(BY_BUTTON);
            passed.add("the back button during a push");
            poppedDuringPush(BY_APP_BACK);
            passed.add("the app's back during a push");
            poppedDuringPush(BY_APP_ROUTES);
            passed.add("the app's pop during a push");
            poppedDuringPush(BY_GESTURE);
            passed.add("a back gesture started and let go during a push");
            shaderPage();
            passed.add("a page with a transition shader");
            scrolledHero();
            passed.add("a scrolled hero");
            nestedHeroes();
            passed.add("nested heroes");
            hiddenSources();
            passed.add("sources clipped or scrolled away");
            noHeroShows(false);
            passed.add("the back button's pop with no hero that shows");
            noHeroShows(true);
            passed.add("a released gesture with no hero that shows");
            releaseThatPopsNothing(false);
            passed.add("a release the page keeps (popOnBack false)");
            releaseThatPopsNothing(true);
            passed.add("a release the app's listener takes");
            detachedDuringGesture();
            passed.add("the stack leaves the window during the gesture");
            detachedDuringBackButtonFlight();
            passed.add("the stack leaves the window during the back button's flight");
            deletedWhileShown(false);
            passed.add("the app deletes the page while the back button's flight runs");
            deletedWhileShown(true);
            passed.add("the app deletes the page it took out during the gesture");
            deletedPageWithoutHeroes();
            passed.add("the app deletes a page without heroes it took out during the gesture");
            appGoesBackAfterDeletingTheDraggedPage();
            passed.add("the app goes back after deleting the dragged page");
            nestedStackInDeletedPage();
            passed.add("a stack nested in a deleted page");
            videoInDeletedPage();
            passed.add("a video deleted in a page that leaves");
            loadingVideoInDeletedPage();
            passed.add("a video deleted while it loads in a page that leaves");
            webInDeletedPage(WEB_SCRIPTED);
            passed.add("a web view deleted in a page that leaves");
            webInDeletedPage(WEB_UNSCRIPTED);
            passed.add("a web view without scripts deleted in a page that leaves");
            webInDeletedPage(WEB_SIZELESS);
            passed.add("a web view of no size deleted in a page that leaves");
            componentInDeletedPage(COMPONENT_SHOWN);
            passed.add("a native component deleted in a page that leaves");
            componentInDeletedPage(COMPONENT_FAST);
            passed.add("a native component deleted in a page that leaves, on a 120 Hz display");
            componentInDeletedPage(COMPONENT_SURFACE);
            passed.add("a native component with a surface view deleted in a page that leaves");
            componentInDeletedPage(COMPONENT_HIDDEN);
            passed.add("a tab bar out of sight deleted in a page that leaves");
            manyInDeletedPage();
            passed.add("twenty components and a page-sized web view deleted at once in a page that leaves");
            texturedInDeletedPage();
            passed.add("twenty-five components with texture views and two web views deleted in one frame");
            transformedInDeletedPage();
            passed.add("components moved, scaled and turned by what holds them deleted in a page that leaves");
            heroesFrozenInFlight();
            passed.add("a web view, a component and a component in a hero deleted while they fly");
            wallInDeletedPage();
            passed.add("a page-sized component with nine texture views deleted in a page that leaves");
            transparentInDeletedPage();
            passed.add("a transparent page-sized web view and a component deleted in a page that leaves");
            takenDownWithItsBatch();
            passed.add("a component deleted with its page taken down in the same batch");
            unseenInDeletedPage();
            passed.add("components out of sight deleted in a page that leaves");
            innerFlightInDeletedPage();
            passed.add("a stack in a deleted page ends its own flight as it leaves the window");
            // Last: the app stops.
            appStopsWhileDeletedViewsShow();
            passed.add("the app stops while a deleted page still shows leaving");
            result.putString("stream", "HeroFlightRegression: PASS (" + String.join(", ", passed) + ")\n"
                    + releaseFrames);
        } catch (Throwable error) {
            result.putString("stream", "HeroFlightRegression: FAIL after " + passed + " "
                    + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        } finally {
            if (host != null) onMain(host::finish);
            copies.quitSafely();
        }
        finish(status, result);
    }

    /**
     * Halfway through a back gesture the page is half faded and not moved, both heroes that show fly between their
     * ends, the later link drawn over the earlier, and neither hero nor source shows in place, even after the
     * mounter sets their alpha. The hero whose source is off screen does not fly and stays on the page.
     */
    private void midGesture() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        sent();
        onMain(() -> {
            host.stack.backStarted();
            host.stack.backProgressed(0.5f);
        });
        await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
        onMain(() -> {
            HeroFlight f = host.stack.flight();
            require(f.flying() == 2, "the two heroes whose sources show fly, the third does not (" + f.flying() + ")");
            View page = host.screens[PAGE], list = host.screens[LIST];
            require(Math.abs(page.getAlpha() - 0.5f) < 0.01f, "a shared page fades with the finger (" + page.getAlpha() + ")");
            require(page.getTranslationX() == 0 && list.getTranslationX() == 0, "a shared page does not slide ("
                    + page.getTranslationX() + ", " + list.getTranslationX() + ")");
            for (int i = 0; i < 2; i++) {
                RectF at = f.bounds(i), from = f.from(i), to = f.to(i);
                require(near(at.left, mid(from.left, to.left)) && near(at.top, mid(from.top, to.top))
                        && near(at.width(), mid(from.width(), to.width())),
                        "hero " + i + " is halfway: " + at + " between " + from + " and " + to);
            }
            for (int id : new int[] {HERO_A, HERO_B, SOURCE_A, SOURCE_B}) {
                require(host.views[id].getTransitionAlpha() == 0, "view " + id + " is hidden while its hero flies");
            }
            require(host.views[HERO_C].getTransitionAlpha() == 1 && host.views[SOURCE_C].getTransitionAlpha() == 1,
                    "a hero whose source does not show stays on its page");
            // What a style or bound value would write: the hidden views stay hidden.
            host.views[SOURCE_A].setAlpha(1);
            host.views[HERO_A].setAlpha(1);
        });
        Bitmap shot = shot("mid-gesture-0.5");
        onMain(() -> {
            HeroFlight f = host.stack.flight();
            int[] origin = origin();
            RectF a = f.bounds(0), b = f.bounds(1);
            int flyingA = pixel(shot, origin, a.left + 8, a.centerY());
            require(isBlue(flyingA), "hero A shows where it flies (" + hex(flyingA) + ")");
            int flyingB = pixel(shot, origin, b.centerX(), b.centerY());
            require(Color.red(flyingB) > 150 && Color.blue(flyingB) < 150,
                    "the later link is drawn over the earlier (" + hex(flyingB) + ")");
            RectF source = f.to(0);
            int atSource = pixel(shot, origin, source.centerX(), source.bottom - 6);
            require(!isBlue(atSource), "source A does not show in place while its hero flies (" + hex(atSource) + ")");
            RectF hero = f.from(0);
            int atHero = pixel(shot, origin, hero.right - 6, hero.bottom - 6);
            require(!isBlue(atHero), "hero A does not show on the fading page (" + hex(atHero) + ")");
        });
    }

    /** Giving the gesture up takes the heroes back onto the page with it; then every view shows again. */
    private void cancelled() throws Exception {
        float[] last = {Float.MAX_VALUE};
        boolean[] backwards = {true};
        android.view.ViewTreeObserver.OnDrawListener record = () -> {
            HeroFlight f = host.stack.flight();
            if (f == null || f.flying() == 0) return;
            float top = f.bounds(0).top;
            if (top > last[0] + 1) backwards[0] = false;
            last[0] = top;
        };
        onMain(() -> {
            host.stack.getViewTreeObserver().addOnDrawListener(record);
            host.stack.backCancelled();
        });
        try {
            await(() -> host.stack.flight() == null && host.screens[PAGE].getAlpha() == 1);
        } finally {
            onMain(() -> host.stack.getViewTreeObserver().removeOnDrawListener(record));
        }
        settled(PAGE);
        onMain(() -> {
            require(backwards[0], "the hero goes back up to the page, never down");
            for (int id : new int[] {HERO_A, HERO_B, SOURCE_A, SOURCE_B}) {
                require(host.views[id].getTransitionAlpha() == 1, "view " + id + " shows again after a cancel");
            }
            require(host.stack.top() == host.screens[PAGE] && host.stack.popped.isEmpty(), "the page stays");
        });
        nothingSent("giving the gesture up");
    }

    /**
     * The finger lets go at 40%: the page goes on fading from 60% and the hero from where it is, frame after frame,
     * without a jump (before, the page slid 40% and was put back in place to fade from there).
     */
    private void released() throws Exception {
        float[] steps = {0.1f, 0.2f, 0.3f, 0.4f};
        onMain(host.stack::backStarted);
        for (float p : steps) {
            onMain(() -> host.stack.backProgressed(p));
            await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
            shot("release-gesture-" + p);
        }
        List<float[]> drawn = new ArrayList<>();
        android.view.ViewTreeObserver.OnDrawListener record = () -> {
            HeroFlight f = host.stack.flight();
            View page = host.screens[PAGE];
            if (f == null || f.flying() == 0) return;
            RectF b = f.bounds(0);
            drawn.add(new float[] {page.getAlpha(), page.getTranslationX(), b.left, b.top, b.width()});
        };
        float[] before = new float[3];
        onMain(() -> {
            View page = host.screens[PAGE];
            RectF b = host.stack.flight().bounds(0);
            before[0] = page.getAlpha();
            before[1] = b.top;
            before[2] = b.width();
            host.stack.getViewTreeObserver().addOnDrawListener(record);
            host.stack.pop();
            require(near(page.getAlpha(), before[0]) && page.getTranslationX() == 0,
                    "the page goes on from where the finger left it (" + page.getAlpha() + " after " + before[0] + ")");
            RectF now = host.stack.flight().bounds(0);
            require(near(now.top, before[1]) && near(now.width(), before[2]),
                    "the hero goes on from where the finger left it (" + now + ")");
            require(host.sent.isEmpty(), "the page is dismissed once its heroes land, not before (" + host.sent + ")");
        });
        for (int i = 0; i < 4; i++) {
            Thread.sleep(40);
            shot("release-after-" + i);
        }
        try {
            settled(LIST);
            await(() -> host.stack.flight() == null);
        } finally {
            onMain(() -> host.stack.getViewTreeObserver().removeOnDrawListener(record));
        }
        onMain(() -> {
            require(!drawn.isEmpty(), "frames were drawn while the pop went on");
            float alpha = before[0], top = before[1], width = before[2];
            releaseFrames.append(String.format(java.util.Locale.ROOT,
                    "at release: page alpha %.3f, hero A top %.0f, %.0f wide%n", alpha, top, width));
            for (float[] d : drawn) {
                releaseFrames.append(String.format(java.util.Locale.ROOT,
                        "released frame: page alpha %.3f offset %.0f, hero A at (%.0f, %.0f) %.0f wide%n",
                        d[0], d[1], d[2], d[3], d[4]));
                require(d[0] <= alpha + 0.01f, "the page never comes back (" + d[0] + " after " + alpha + ")");
                require(d[1] == 0, "the page never slides (" + d[1] + ")");
                require(d[3] >= top - 1 && d[4] <= width + 1, "the hero only goes on toward its source ("
                        + Arrays.toString(d) + " after top " + top + ", width " + width + ")");
                alpha = d[0];
                top = d[3];
                width = d[4];
            }
            for (int id : new int[] {SOURCE_A, SOURCE_B}) {
                require(host.views[id].getTransitionAlpha() == 1, "source " + id + " shows once its hero landed");
            }
            require(host.stack.popped.contains(PAGE), "the stack popped the page itself");
        });
        returnedThenDismissed(PAGE);
        shot("release-landed");
    }

    /** The back button (or the toolbar's arrow, Android 13 and older) flies the heroes from the page on. */
    private void backButton() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        sent();
        float[] first = {-1};
        android.view.ViewTreeObserver.OnDrawListener record = () -> {
            HeroFlight f = host.stack.flight();
            if (first[0] < 0 && f != null && f.flying() > 0) first[0] = f.bounds(0).top - f.from(0).top;
        };
        onMain(() -> {
            host.stack.getViewTreeObserver().addOnDrawListener(record);
            host.stack.pop();
            require(host.stack.flight() != null, "the back button flies the heroes");
            require(host.sent.isEmpty(), "the page is dismissed once its heroes land, not before (" + host.sent + ")");
        });
        try {
            settled(LIST);
            await(() -> host.stack.flight() == null);
        } finally {
            onMain(() -> host.stack.getViewTreeObserver().removeOnDrawListener(record));
        }
        onMain(() -> {
            require(first[0] >= 0, "a frame showed the hero flying");
            for (int id : new int[] {SOURCE_A, SOURCE_B}) {
                require(host.views[id].getTransitionAlpha() == 1, "source " + id + " shows once its hero landed");
            }
        });
        returnedThenDismissed(PAGE);
    }

    /**
     * The app takes the page out itself while the back button's flight runs, before the core hears the heroes are
     * back: the core moves the sources from the heroes meanwhile. The hero lands, and the move it already showed
     * ends then instead of playing again.
     */
    private void appPopsDuringBackButtonFlight() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        sent();
        onMain(() -> host.stack.pop());
        await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
        // The core's move of the source from the hero's frame, as the app's pop sends it.
        android.animation.ValueAnimator move = android.animation.ValueAnimator.ofFloat(0, 1);
        onMain(() -> {
            move.setDuration(10000);
            move.start();
            layoutAnimators().put(SOURCE_A, move);
            // What the mounter does when the app takes the page out.
            host.stack.screens.remove((Integer) PAGE);
            host.stack.popped.remove((Integer) PAGE);
            host.stack.reconcile();
            require(host.stack.flight() != null, "the flight goes on after the app pops the page");
        });
        settled(LIST);
        await(() -> host.stack.flight() == null);
        onMain(() -> {
            boolean running = move.isRunning();
            move.cancel();
            layoutAnimators().remove(SOURCE_A);
            require(!running, "the core's move of the source ends when the hero lands");
            require(host.views[SOURCE_A].getTransitionAlpha() == 1, "the source shows once the hero landed");
        });
        nothingSent("a page the app took out during its flight");
    }

    /** The mounter's running layout animations (the core's moves), by node id. */
    @SuppressWarnings("unchecked")
    private android.util.SparseArray<android.animation.Animator> layoutAnimators() {
        try {
            java.lang.reflect.Field field = Mounter.class.getDeclaredField("layoutAnimators");
            field.setAccessible(true);
            return (android.util.SparseArray<android.animation.Animator>) field.get(host.mounter);
        } catch (ReflectiveOperationException error) {
            throw new AssertionError(error);
        }
    }

    /**
     * The app takes the page out while the user drags it back: the hero goes on following the finger, and the pop
     * ends whether the finger lets go ({@code letGo}) or gives up; the page does not come back and nothing more pops.
     */
    private void appPopsDuringGesture(boolean letGo) throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        sent();
        onMain(() -> {
            host.stack.backStarted();
            host.stack.backProgressed(0.3f);
        });
        await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
        float[] before = new float[1];
        onMain(() -> {
            before[0] = host.stack.flight().bounds(0).top;
            setRoutes(LIST);
            require(host.stack.flight() != null, "the flight goes on after the app pops the page");
            host.stack.backProgressed(0.6f);
            require(near(host.screens[PAGE].getAlpha(), 0.4f), "the page still follows the finger");
            require(host.stack.flight().bounds(0).top > before[0] + 1, "the hero still follows the finger");
            require(host.views[SOURCE_A].getTransitionAlpha() == 0, "the source stays hidden while the hero flies");
            if (letGo) require(host.stack.backInvoked(), "letting go ends the app's pop, nothing more pops");
            else host.stack.backCancelled();
        });
        settled(LIST);
        await(() -> host.stack.flight() == null);
        onMain(() -> {
            require(host.views[SOURCE_A].getTransitionAlpha() == 1, "the source shows once the hero landed");
            require(host.stack.top() == host.screens[LIST], "only the app's pop happened");
        });
        nothingSent("the app's pop during the gesture");
    }

    /**
     * The app takes out the dragged page and the one under it while the user drags: the gesture is over, its
     * heroes show in place again, and letting go pops nothing more.
     */
    private void appPopsFurtherDuringGesture() throws Exception {
        routes(LIST, DETAIL, PAGE);
        settled(PAGE);
        sent();
        onMain(() -> {
            host.stack.backStarted();
            host.stack.backProgressed(0.3f);
        });
        onMain(() -> {
            setRoutes(LIST);
            require(host.stack.flight() == null, "the gesture's flight ends with the gesture");
            require(host.stack.backInvoked(), "letting go pops nothing more");
        });
        settled(LIST);
        onMain(() -> {
            require(host.stack.top() == host.screens[LIST], "only the app's pop happened");
            for (int id : new int[] {HERO_A, HERO_B, SOURCE_A, SOURCE_B}) {
                require(host.views[id].getTransitionAlpha() == 1, "view " + id + " shows again");
            }
        });
        nothingSent("the app's pop of two pages during the gesture");
    }

    /**
     * The app takes out a page under the two the gesture moves: the gesture and its heroes go on, and giving it up
     * brings the page back with them.
     */
    private void appChangesDeeperPagesDuringGesture() throws Exception {
        routes(DETAIL, LIST, PAGE);
        settled(PAGE);
        sent();
        onMain(() -> {
            host.stack.backStarted();
            host.stack.backProgressed(0.3f);
        });
        await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
        onMain(() -> {
            float top = host.stack.flight().bounds(0).top;
            setRoutes(LIST, PAGE);
            require(host.stack.flight() != null, "the flight goes on");
            require(host.stack.indexOfChild(host.screens[DETAIL]) < 0, "the page the app took out left");
            host.stack.backProgressed(0.6f);
            require(near(host.screens[PAGE].getAlpha(), 0.4f), "the page still follows the finger");
            require(host.stack.flight().bounds(0).top > top + 1, "the hero still follows the finger");
            host.stack.backCancelled();
        });
        settled(PAGE);
        await(() -> host.stack.flight() == null);
        onMain(() -> require(host.views[SOURCE_A].getTransitionAlpha() == 1
                && host.views[HERO_A].getTransitionAlpha() == 1, "the views show again"));
        nothingSent("a gesture given up while the app changed the pages under it");
    }

    /**
     * The app takes the dragged page out, then changes the stack again while the finger still holds it: the page
     * leaves at once (before, it stayed in the stack half faded, a layer nobody removed) and letting go pops nothing
     * more (before, it popped the page the app just pushed).
     */
    private void appChangesAgainAfterTakingTheDraggedPage() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        sent();
        onMain(() -> {
            host.stack.backStarted();
            host.stack.backProgressed(0.4f);
        });
        await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
        onMain(() -> {
            setRoutes(LIST);
            require(host.stack.flight() != null, "the flight goes on after the app pops the page");
            setRoutes(LIST, DETAIL);
            require(host.stack.indexOfChild(host.screens[PAGE]) < 0, "the dragged page the app took out leaves");
            require(host.stack.flight() == null, "its flight ends");
            require(host.stack.backInvoked(), "letting go pops nothing more");
        });
        settled(DETAIL);
        onMain(() -> {
            require(host.stack.top() == host.screens[DETAIL] && host.stack.depth() == 2, "only the app's changes happened");
            for (int id : new int[] {HERO_A, HERO_B, SOURCE_A, SOURCE_B}) {
                require(host.views[id].getTransitionAlpha() == 1, "view " + id + " shows again");
            }
        });
        nothingSent("the app's changes during the gesture");
    }

    /**
     * The app takes the dragged page out, then goes back itself ({@code Command::Back}) while the finger still holds
     * it: the dragged page leaves, the app's back pops the page it uncovered, and letting go pops nothing more.
     */
    private void appGoesBackAfterTakingTheDraggedPage() throws Exception {
        routes(DETAIL, LIST, PAGE);
        settled(PAGE);
        sent();
        onMain(() -> {
            host.stack.backStarted();
            host.stack.backProgressed(0.4f);
        });
        await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
        onMain(() -> {
            setRoutes(DETAIL, LIST);
            // `Command::Back` without a modal: the innermost stack goes back.
            host.stack.back();
            require(host.stack.indexOfChild(host.screens[PAGE]) < 0, "the dragged page the app took out leaves");
            require(host.stack.top() == host.screens[DETAIL], "the app's back pops the page it uncovered");
            require(host.stack.backInvoked(), "letting go pops nothing more");
        });
        settled(DETAIL);
        onMain(() -> require(host.stack.depth() == 1, "only the app's back popped"));
        require(sent().equals(List.of(dismissed(LIST))), "only the page the app's back popped is dismissed");
    }

    /**
     * The app takes the dragged page out, then brings it back on top while the finger still holds it: the preview
     * ends, and letting go pops the page as the back button does, as when the app's change leaves the dragged page
     * on top (before, letting go popped nothing and the page stayed).
     */
    private void appBringsTheDraggedPageBack() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        sent();
        android.window.OnBackAnimationCallback callback =
                (android.window.OnBackAnimationCallback) BackCallbacks.create(host.owner, host.mounter);
        onMain(() -> {
            stacks().add(host.stack);
            host.pressed = null;
        });
        try {
            onMain(() -> {
                callback.onBackStarted(new android.window.BackEvent(0, 500, 0, android.window.BackEvent.EDGE_LEFT));
                callback.onBackProgressed(new android.window.BackEvent(0, 500, 0.4f, android.window.BackEvent.EDGE_LEFT));
                require(host.stack.flight() != null, "the gesture moves the page");
            });
            await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
            onMain(() -> {
                setRoutes(LIST);
                require(host.stack.flight() != null, "the flight goes on after the app pops the page");
                setRoutes(LIST, PAGE);
                require(host.stack.flight() == null, "the gesture's flight ends");
                require(host.stack.top() == host.screens[PAGE], "the page is back on top");
            });
            settled(PAGE);
            nothingSent("the app bringing the dragged page back");
            onMain(callback::onBackInvoked);
            onMain(() -> require(Boolean.TRUE.equals(host.pressed), "the press was handled (" + host.pressed + ")"));
            settled(LIST);
            await(() -> host.stack.flight() == null);
            onMain(() -> require(host.stack.popped.contains(PAGE), "letting go popped the page"));
        } finally {
            onMain(() -> stacks().remove(host.stack));
        }
        returnedThenDismissed(PAGE);
    }

    /**
     * The app takes the dragged page out, brings it back, then takes it out again while the finger still holds it:
     * letting go pops nothing more, the page being gone when the finger lets go (before, it popped the page under
     * it too).
     */
    private void appTakesTheDraggedPageAgain() throws Exception {
        routes(DETAIL, LIST, PAGE);
        settled(PAGE);
        sent();
        android.window.OnBackAnimationCallback callback =
                (android.window.OnBackAnimationCallback) BackCallbacks.create(host.owner, host.mounter);
        onMain(() -> {
            stacks().add(host.stack);
            host.pressed = null;
        });
        try {
            onMain(() -> {
                callback.onBackStarted(new android.window.BackEvent(0, 500, 0, android.window.BackEvent.EDGE_LEFT));
                callback.onBackProgressed(new android.window.BackEvent(0, 500, 0.4f, android.window.BackEvent.EDGE_LEFT));
                require(host.stack.flight() != null, "the gesture moves the page");
                setRoutes(DETAIL, LIST);
                setRoutes(DETAIL, LIST, PAGE);
            });
            settled(PAGE);
            routes(DETAIL, LIST);
            settled(LIST);
            onMain(callback::onBackInvoked);
            onMain(() -> {
                require(host.pressed == null, "letting go pops nothing more (" + host.pressed + ")");
                require(host.stack.top() == host.screens[LIST] && host.stack.depth() == 2, "only the app's changes happened");
            });
        } finally {
            onMain(() -> stacks().remove(host.stack));
        }
        nothingSent("the app's changes during the gesture");
    }

    /**
     * The app takes the dragged page out and goes back ({@code Command::Back}), then brings the dragged page back
     * while the finger still holds it: letting go pops it as the back button does (before, letting go popped
     * nothing and the page stayed).
     */
    private void appGoesBackThenBringsTheDraggedPageBack() throws Exception {
        routes(DETAIL, LIST, PAGE);
        settled(PAGE);
        sent();
        android.window.OnBackAnimationCallback callback =
                (android.window.OnBackAnimationCallback) BackCallbacks.create(host.owner, host.mounter);
        onMain(() -> {
            stacks().add(host.stack);
            host.pressed = null;
        });
        try {
            onMain(() -> {
                callback.onBackStarted(new android.window.BackEvent(0, 500, 0, android.window.BackEvent.EDGE_LEFT));
                callback.onBackProgressed(new android.window.BackEvent(0, 500, 0.4f, android.window.BackEvent.EDGE_LEFT));
                require(host.stack.flight() != null, "the gesture moves the page");
                setRoutes(DETAIL, LIST);
                host.stack.back();
                require(host.stack.top() == host.screens[DETAIL], "the app's back pops the page it uncovered");
            });
            settled(DETAIL);
            require(sent().equals(List.of(dismissed(LIST))), "the page the app's back popped is dismissed");
            routes(DETAIL, PAGE);
            settled(PAGE);
            onMain(callback::onBackInvoked);
            onMain(() -> require(Boolean.TRUE.equals(host.pressed), "the press was handled (" + host.pressed + ")"));
            settled(DETAIL);
            await(() -> host.stack.flight() == null);
            onMain(() -> require(host.stack.popped.contains(PAGE), "letting go popped the page"));
        } finally {
            onMain(() -> stacks().remove(host.stack));
        }
        returnedThenDismissed(PAGE);
    }

    /**
     * The finger lets go through the back callback: the press goes on as the back button's and pops the dragged page,
     * once, and the gesture keeps nothing for a later release.
     */
    private void releasedThroughCallbacks() throws Exception {
        routes(DETAIL, LIST, PAGE);
        settled(PAGE);
        sent();
        android.window.OnBackAnimationCallback callback =
                (android.window.OnBackAnimationCallback) BackCallbacks.create(host.owner, host.mounter);
        onMain(() -> {
            stacks().add(host.stack);
            host.pressed = null;
        });
        try {
            onMain(() -> {
                callback.onBackStarted(new android.window.BackEvent(0, 500, 0, android.window.BackEvent.EDGE_LEFT));
                callback.onBackProgressed(new android.window.BackEvent(0, 500, 0.4f, android.window.BackEvent.EDGE_LEFT));
                require(host.stack.flight() != null, "the gesture moves the page");
            });
            await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
            onMain(callback::onBackInvoked);
            onMain(() -> {
                require(Boolean.TRUE.equals(host.pressed), "the press was handled (" + host.pressed + ")");
                require(dragEnded() == null, "the gesture keeps nothing for a later release");
            });
            settled(LIST);
            await(() -> host.stack.flight() == null);
            onMain(() -> require(host.stack.depth() == 2 && host.stack.popped.contains(PAGE), "one page popped"));
        } finally {
            onMain(() -> stacks().remove(host.stack));
        }
        returnedThenDismissed(PAGE);
    }

    /**
     * The app goes back itself ({@code Command::Back}) while the finger drags the page: its back pops the dragged
     * page from where the finger left it, and letting go then pops nothing more (before, it popped the page under
     * it too).
     */
    private void appGoesBackDuringTheGesture() throws Exception {
        routes(DETAIL, LIST, PAGE);
        settled(PAGE);
        sent();
        android.window.OnBackAnimationCallback callback =
                (android.window.OnBackAnimationCallback) BackCallbacks.create(host.owner, host.mounter);
        onMain(() -> {
            stacks().add(host.stack);
            host.pressed = null;
        });
        try {
            onMain(() -> {
                callback.onBackStarted(new android.window.BackEvent(0, 500, 0, android.window.BackEvent.EDGE_LEFT));
                callback.onBackProgressed(new android.window.BackEvent(0, 500, 0.4f, android.window.BackEvent.EDGE_LEFT));
                require(host.stack.flight() != null, "the gesture moves the page");
            });
            await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
            onMain(() -> {
                host.stack.back();
                require(host.stack.popped.contains(PAGE), "the app's back pops the dragged page");
            });
            settled(LIST);
            await(() -> host.stack.flight() == null);
            onMain(callback::onBackInvoked);
            onMain(() -> {
                require(host.pressed == null, "letting go pops nothing more (" + host.pressed + ")");
                require(host.stack.top() == host.screens[LIST] && host.stack.depth() == 2, "only the app's back popped");
            });
        } finally {
            onMain(() -> stacks().remove(host.stack));
        }
        returnedThenDismissed(PAGE);
    }

    /**
     * The app pushes a page while the finger drags the page ({@code orphaned}: after taking the dragged page out
     * and bringing it back): letting go pops nothing, the pushed page stays on top (before, letting go popped the
     * page the app just pushed). A gesture pops at most the page it dragged.
     */
    private void appPushesDuringTheGesture(boolean orphaned) throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        sent();
        android.window.OnBackAnimationCallback callback =
                (android.window.OnBackAnimationCallback) BackCallbacks.create(host.owner, host.mounter);
        onMain(() -> {
            stacks().add(host.stack);
            host.pressed = null;
        });
        try {
            onMain(() -> {
                callback.onBackStarted(new android.window.BackEvent(0, 500, 0, android.window.BackEvent.EDGE_LEFT));
                callback.onBackProgressed(new android.window.BackEvent(0, 500, 0.4f, android.window.BackEvent.EDGE_LEFT));
                require(host.stack.flight() != null, "the gesture moves the page");
                if (orphaned) {
                    setRoutes(LIST);
                    setRoutes(LIST, PAGE);
                }
            });
            if (orphaned) settled(PAGE);
            routes(LIST, PAGE, DETAIL);
            settled(DETAIL);
            onMain(callback::onBackInvoked);
            onMain(() -> {
                require(host.pressed == null, "letting go pops nothing (" + host.pressed + ")");
                require(host.stack.top() == host.screens[DETAIL] && host.stack.depth() == 3,
                        "the page the app pushed stays on top");
            });
        } finally {
            onMain(() -> stacks().remove(host.stack));
        }
        nothingSent("the app's push during the gesture");
    }

    /**
     * The app changes the page under the dragged one, which ends the gesture with the dragged page still on top,
     * then pops the dragged page itself before the finger lets go: letting go pops nothing more, the page being gone
     * by then (before this was decided at the release, it popped the page under it too).
     */
    private void appPopsAfterEndingTheGesture() throws Exception {
        routes(DETAIL, LIST, PAGE);
        settled(PAGE);
        sent();
        android.window.OnBackAnimationCallback callback =
                (android.window.OnBackAnimationCallback) BackCallbacks.create(host.owner, host.mounter);
        onMain(() -> {
            stacks().add(host.stack);
            host.pressed = null;
        });
        try {
            onMain(() -> {
                callback.onBackStarted(new android.window.BackEvent(0, 500, 0, android.window.BackEvent.EDGE_LEFT));
                callback.onBackProgressed(new android.window.BackEvent(0, 500, 0.4f, android.window.BackEvent.EDGE_LEFT));
                require(host.stack.flight() != null, "the gesture moves the page");
                setRoutes(LIST, DETAIL, PAGE);
                require(host.stack.flight() == null && host.stack.top() == host.screens[PAGE],
                        "the change ends the gesture, the dragged page on top");
            });
            settled(PAGE);
            routes(LIST, DETAIL);
            settled(DETAIL);
            onMain(callback::onBackInvoked);
            onMain(() -> {
                require(host.pressed == null, "letting go pops nothing more (" + host.pressed + ")");
                require(host.stack.top() == host.screens[DETAIL] && host.stack.depth() == 2, "only the app's changes happened");
            });
        } finally {
            onMain(() -> stacks().remove(host.stack));
        }
        nothingSent("the app's changes during the gesture");
    }

    /** The page of a gesture the app's change or back ended, kept for the release, or null. */
    private StackBox.ScreenBox dragEnded() {
        try {
            java.lang.reflect.Field field = StackBox.class.getDeclaredField("dragEnded");
            field.setAccessible(true);
            return (StackBox.ScreenBox) field.get(host.stack);
        } catch (ReflectiveOperationException error) {
            throw new AssertionError(error);
        }
    }

    /** A page without heroes is dismissed as it pops, without a signal. */
    private void pageWithoutHeroes() throws Exception {
        routes(LIST, DETAIL);
        settled(DETAIL);
        sent();
        onMain(() -> {
            host.stack.pop();
            require(host.stack.flight() == null, "nothing flies");
            require(host.sent.equals(List.of(dismissed(DETAIL))), "the page is dismissed at once (" + host.sent + ")");
            host.sent.clear();
        });
        settled(LIST);
        nothingSent("the end of a pop without heroes");
    }

    /**
     * A second pop while the heroes of the first fly ends that flight first: its page hears the signal and its
     * dismissal then, once, before the second page's. The first pop lands at once, its page gone, so one animator
     * moves the pages (before, the first went on alongside the second, both moving the page between them, and
     * settled the stack under it as it ended).
     */
    private void twoPopsInARow() throws Exception {
        routes(DETAIL, LIST, PAGE);
        settled(PAGE);
        sent();
        android.animation.Animator[] first = new android.animation.Animator[1];
        onMain(() -> {
            host.stack.pop();
            first[0] = stackTransition();
        });
        await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
        onMain(() -> {
            require(host.sent.isEmpty(), "the first page waits for its heroes (" + host.sent + ")");
            require(first[0] != null && first[0].isRunning(), "the first pop still runs");
            host.stack.pop();
            require(!first[0].isRunning(), "the first pop ends as the second starts");
            require(host.stack.indexOfChild(host.screens[PAGE]) < 0, "the first page is gone at once");
            require(stackTransition() != null && stackTransition().isRunning(), "the second pop runs");
            require(host.sent.equals(List.of(returned(PAGE), dismissed(PAGE), dismissed(LIST))),
                    "the first flight ends, then the second page goes (" + host.sent + ")");
            host.sent.clear();
        });
        settled(DETAIL);
        await(() -> host.stack.getChildCount() == 1);
        onMain(() -> {
            for (int id : new int[] {HERO_A, HERO_B, SOURCE_A, SOURCE_B}) {
                require(host.views[id].getTransitionAlpha() == 1, "view " + id + " shows again");
            }
        });
        nothingSent("the end of two pops");
    }

    /**
     * A pop that comes while the push of its page still runs turns the push back from where it got: the back button
     * ({@code BY_BUTTON}), the app's back ({@code Command::Back}), the app's routes, or a back gesture started and let
     * go during the push (the gesture does not take a page its push still brings; its release goes back as the
     * button does). One animator moves the pages: the push stops as the pop starts, the page goes on from where the
     * push left it, frame after frame without coming back, and the heroes of a shared page fly from where they are
     * with it. Before, the button's and the app's back ran a pop alongside the push, both moving the pages until the
     * push ended and settled the stack under the pop; the app's routes put the page back in place before it left.
     */
    private void poppedDuringPush(int way) throws Exception {
        int top = way == BY_BUTTON || way == BY_GESTURE ? PAGE : DETAIL;
        boolean fade = top == PAGE;
        View page = host.screens[top];
        routes(LIST);
        settled(LIST);
        sent();
        android.window.OnBackAnimationCallback callback = way == BY_GESTURE
                ? (android.window.OnBackAnimationCallback) BackCallbacks.create(host.owner, host.mounter)
                : null;
        // Each frame drawn once the pop started: the page's alpha and offset; with a flight, how far hero A is along
        // its way and how opaque it is drawn.
        List<float[]> drawn = new ArrayList<>();
        // How far the push got, and the page's alpha there.
        float[] start = {0, 1};
        android.view.ViewTreeObserver.OnDrawListener record = () -> {
            HeroFlight f = host.stack.flight();
            float along = -1, shows = -1;
            if (f != null && f.flying() > 0) {
                RectF from = f.from(0), to = f.to(0);
                along = (f.bounds(0).top - from.top) / (to.top - from.top);
                shows = f.alpha(0);
            }
            drawn.add(new float[] {page.getAlpha(), page.getTranslationX(), along, shows});
        };
        onMain(() -> {
            stacks().add(host.stack);
            host.pressed = null;
        });
        try {
            onMain(() -> {
                setRoutes(LIST, top);
                android.animation.ValueAnimator push = (android.animation.ValueAnimator) stackTransition();
                require(push != null && push.isRunning(), "the push runs");
                // Part of the way, as a frame drawn 60 ms in shows it.
                push.setCurrentPlayTime(60);
                float alpha = page.getAlpha(), offset = page.getTranslationX(), w = host.stack.getWidth();
                require(fade ? alpha > 0.2f && alpha < 0.8f : offset > 0.2f * w && offset < 0.8f * w,
                        "the push is part of the way (" + alpha + ", " + offset + ")");
                start[0] = fade ? 1 - alpha : offset / w;
                start[1] = alpha;
                switch (way) {
                    case BY_BUTTON:
                        host.stack.pop();
                        break;
                    case BY_APP_BACK:
                        host.stack.back();
                        break;
                    case BY_APP_ROUTES:
                        setRoutes(LIST);
                        break;
                    default:
                        callback.onBackStarted(new android.window.BackEvent(0, 500, 0, android.window.BackEvent.EDGE_LEFT));
                        callback.onBackProgressed(new android.window.BackEvent(0, 500, 0.3f, android.window.BackEvent.EDGE_LEFT));
                        require(Math.abs(page.getAlpha() - alpha) < 0.01f && host.stack.flight() == null,
                                "the gesture does not take a page its push still brings");
                        callback.onBackInvoked();
                        require(Boolean.TRUE.equals(host.pressed), "the release goes back as the button does ("
                                + host.pressed + ")");
                        break;
                }
                require(!push.isRunning(), "the push stops as the pop starts");
                android.animation.Animator pop = stackTransition();
                require(pop != null && pop != push && pop.isRunning(), "the pop runs");
                require(Math.abs(page.getAlpha() - alpha) < 0.01f && Math.abs(page.getTranslationX() - offset) <= 1,
                        "the page goes on from where the push left it (" + page.getAlpha() + ", "
                                + page.getTranslationX() + " after " + alpha + ", " + offset + ")");
                host.stack.getViewTreeObserver().addOnDrawListener(record);
            });
            settled(LIST);
            await(() -> host.stack.flight() == null);
        } finally {
            onMain(() -> {
                host.stack.getViewTreeObserver().removeOnDrawListener(record);
                stacks().remove(host.stack);
            });
        }
        onMain(() -> {
            require(!drawn.isEmpty(), "frames were drawn while the pop went on");
            float alpha = drawn.get(0)[0], offset = drawn.get(0)[1];
            boolean flew = false;
            for (float[] d : drawn) {
                require(d[0] <= alpha + 0.01f && d[1] >= offset - 1, "the page only goes on leaving ("
                        + Arrays.toString(d) + " after " + alpha + ", " + offset + ")");
                alpha = d[0];
                offset = d[1];
                if (d[2] < 0 || d[0] <= 0) continue;
                flew = true;
                // The page's pop from where the push left it, and the hero from where it was, keep step.
                float t = 1 - d[0], expected = (t - start[0]) / (1 - start[0]);
                require(Math.abs(d[2] - expected) < 0.05f, "the hero flies from where it was, in step with the page ("
                        + d[2] + " along, the page " + t + " from " + start[0] + ")");
                // Drawn over the page, it starts as faded as the page was and comes in as it goes, without a jump.
                float shows = start[1] + (1 - start[1]) * d[2];
                require(Math.abs(d[3] - shows) < 0.05f, "the hero is as opaque as the page it left, coming in as it"
                        + " goes (" + d[3] + " at " + d[2] + " along, the page " + start[1] + " as the push stopped)");
            }
            if (way == BY_BUTTON || way == BY_GESTURE) require(flew, "the heroes flew");
            require(host.stack.indexOfChild(page) < 0, "the page is gone");
        });
        if (way == BY_BUTTON || way == BY_GESTURE) returnedThenDismissed(PAGE);
        else if (way == BY_APP_BACK) require(sent().equals(List.of(dismissed(DETAIL))), "the page is dismissed");
        else nothingSent("the app's own pop");
    }

    /**
     * A page that leaves through its `transitionShader` flies no heroes, as a pop the app makes: the shader takes
     * the place of its animation. It is dismissed at once, without a signal, so the core moves the sources back.
     */
    private void shaderPage() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        sent();
        onMain(() -> host.mounter.navShaders.put(PAGE, true));
        try {
            onMain(() -> {
                host.stack.backStarted();
                host.stack.backProgressed(0.4f);
                require(host.stack.flight() == null, "the gesture flies nothing");
                host.stack.backCancelled();
            });
            settled(PAGE);
            onMain(() -> {
                host.stack.pop();
                require(host.stack.flight() == null, "the back button flies nothing");
                require(host.sent.equals(List.of(dismissed(PAGE))), "the page is dismissed at once (" + host.sent + ")");
                host.sent.clear();
            });
            settled(LIST);
            onMain(() -> {
                for (int id : new int[] {HERO_A, HERO_B, SOURCE_A, SOURCE_B}) {
                    require(host.views[id].getTransitionAlpha() == 1, "view " + id + " stays shown");
                }
            });
        } finally {
            onMain(() -> host.mounter.navShaders.delete(PAGE));
        }
        nothingSent("the end of a shader page's pop");
    }

    /**
     * A hero that shows its content scrolled flies it scrolled: its child, scrolled into its upper half, flies
     * there (before, the recording missed the scroll: the child flew in the lower half, its background shifted).
     */
    private void scrolledHero() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        links(new int[] {HERO_D, SOURCE_D, 0, 1, 1});
        try {
            onMain(() -> require(host.views[HERO_D].getScrollY() > 0, "the hero is scrolled"));
            onMain(host.stack::backStarted);
            await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
            Bitmap shot = shot("scrolled-hero");
            onMain(() -> {
                HeroFlight f = host.stack.flight();
                RectF at = f.bounds(0), from = f.from(0);
                require(near(at.top, from.top) && near(at.height(), from.height()), "the hero is on its page: " + at);
                int[] origin = origin();
                int upper = pixel(shot, origin, at.centerX(), at.top + at.height() / 4);
                require(isGreen(upper), "the child scrolled into the hero's upper half flies there (" + hex(upper) + ")");
                int lower = pixel(shot, origin, at.centerX(), at.top + at.height() * 3 / 4);
                require(isYellow(lower), "the hero's own background flies under it (" + hex(lower) + ")");
                host.stack.backCancelled();
            });
            await(() -> host.stack.flight() == null);
            settled(PAGE);
        } finally {
            links(LINKS);
        }
    }

    /**
     * A hero inside another, each with its own source: the inner one flies on its own, and the outer one's
     * recording, which holds the inner one's view, does not show it again. The core lists the inner one after the
     * outer one, and the stack draws the flights in link order: while they overlap, the inner one shows over the
     * outer one.
     */
    private void nestedHeroes() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        links(new int[] {HERO_G, SOURCE_G, 0, 0, 0, HERO_H, SOURCE_H, 0, 0, 0});
        try {
            onMain(() -> {
                host.stack.backStarted();
                host.stack.backProgressed(0.05f);
            });
            await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
            Bitmap start = shot("nested-heroes-overlap");
            onMain(() -> {
                HeroFlight f = host.stack.flight();
                RectF outer = f.bounds(0), inner = f.bounds(1);
                require(outer.contains(inner), "the inner hero still flies inside the outer one (" + inner + " in "
                        + outer + ")");
                int shown = pixel(start, origin(), inner.centerX(), inner.centerY());
                require(isPurple(shown), "the inner hero shows over the outer one (" + hex(shown) + ")");
                host.stack.backProgressed(0.5f);
            });
            onMain(() -> {
                require(host.stack.flight().flying() == 2, "both fly (" + host.stack.flight().flying() + ")");
                for (int id : new int[] {HERO_G, HERO_H, SOURCE_G, SOURCE_H}) {
                    require(host.views[id].getTransitionAlpha() == 0, "view " + id + " is hidden while its hero flies");
                }
            });
            Bitmap shot = shot("nested-heroes");
            onMain(() -> {
                HeroFlight f = host.stack.flight();
                RectF outer = f.bounds(0), inner = f.bounds(1);
                View h = host.views[HERO_H];
                // Where the inner hero lies in the outer one (both ends the same size: no scale).
                float x = outer.left + h.getLeft() + h.getWidth() / 2f, y = outer.top + h.getTop() + h.getHeight() / 2f;
                int[] origin = origin();
                int inOuter = pixel(shot, origin, x, y);
                require(isGreen(inOuter), "the outer hero flies without the inner one (" + hex(inOuter) + ")");
                int alone = pixel(shot, origin, inner.centerX(), inner.centerY());
                require(isPurple(alone), "the inner hero flies on its own (" + hex(alone) + ")");
                require(!RectF.intersects(inner, new RectF(x - 4, y - 4, x + 4, y + 4)), "the two flights are apart");
                host.stack.backCancelled();
            });
            await(() -> host.stack.flight() == null);
            settled(PAGE);
            onMain(() -> {
                for (int id : new int[] {HERO_G, HERO_H, SOURCE_G, SOURCE_H}) {
                    require(host.views[id].getTransitionAlpha() == 1, "view " + id + " shows again");
                }
            });
        } finally {
            links(LINKS);
        }
    }

    /**
     * A source that `overflow: hidden` clips away, and one in a row the list scrolled past, do not show: their heroes
     * stay on the page, and the views stay shown. The hero whose source shows flies.
     */
    private void hiddenSources() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        links(new int[] {HERO_A, SOURCE_A, 0, 0, 0, HERO_E, SOURCE_E, 0, 0, 0, HERO_F, SOURCE_F, 0, 0, 0});
        try {
            onMain(() -> require(host.scroll.hostScrollY() > 0, "the list is scrolled past its first row"));
            onMain(() -> {
                host.stack.backStarted();
                host.stack.backProgressed(0.3f);
            });
            await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
            onMain(() -> {
                require(host.stack.flight().flying() == 1, "only the hero whose source shows flies ("
                        + host.stack.flight().flying() + ")");
                for (int id : new int[] {HERO_E, SOURCE_E, HERO_F, SOURCE_F}) {
                    require(host.views[id].getTransitionAlpha() == 1, "view " + id + " stays shown");
                }
                require(host.views[HERO_A].getTransitionAlpha() == 0, "the hero that flies is hidden");
                host.stack.backCancelled();
            });
            await(() -> host.stack.flight() == null);
            settled(PAGE);
        } finally {
            links(LINKS);
        }
    }

    /**
     * A page with links none of which shows on both pages (sources clipped or scrolled away): the pop still runs
     * the flight, with nothing in it, so the core hears the heroes are back before the dismissal, however many
     * flew. The heroes leave with the page and the sources stay where they are, shown; without the signal the core
     * would move the sources from the heroes' frames once the app takes the page out.
     */
    private void noHeroShows(boolean gesture) throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        links(new int[] {HERO_E, SOURCE_E, 0, 0, 0, HERO_F, SOURCE_F, 0, 0, 0});
        sent();
        try {
            if (gesture) {
                onMain(() -> {
                    host.stack.backStarted();
                    host.stack.backProgressed(0.5f);
                });
                await(() -> host.stack.flight() != null && resolved(host.stack.flight()));
            }
            onMain(() -> {
                host.stack.pop();
                HeroFlight f = host.stack.flight();
                require(f != null, "the pop runs the flight");
                require(host.sent.isEmpty(), "the page is dismissed once the flight ends (" + host.sent + ")");
            });
            await(() -> host.stack.flight() == null || resolved(host.stack.flight()));
            onMain(() -> {
                HeroFlight f = host.stack.flight();
                require(f == null || f.flying() == 0, "no hero flies (" + (f == null ? 0 : f.flying()) + ")");
                for (int id : new int[] {HERO_E, SOURCE_E, HERO_F, SOURCE_F}) {
                    require(host.views[id].getTransitionAlpha() == 1, "view " + id + " stays shown");
                }
            });
            settled(LIST);
            await(() -> host.stack.flight() == null);
            returnedThenDismissed(PAGE);
        } finally {
            links(LINKS);
        }
    }

    /** Whether the flight recorded its heroes (the first frame that draws it). */
    private static boolean resolved(HeroFlight flight) {
        try {
            java.lang.reflect.Field field = HeroFlight.class.getDeclaredField("resolved");
            field.setAccessible(true);
            return field.getBoolean(flight);
        } catch (ReflectiveOperationException error) {
            throw new AssertionError(error);
        }
    }

    /**
     * The finger lets go, but the press pops nothing: the page came to keep the user ({@code popOnBack} false)
     * during the gesture, or the app started listening to the button ({@code listener}), which then hears the
     * press. The press goes on to the mounter as with an engine running, which handles it without popping: the page
     * and its heroes go back as for a cancel (before, the page stayed half faded and the heroes half way, the real
     * views hidden).
     */
    private void releaseThatPopsNothing(boolean listener) throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        sent();
        android.window.OnBackAnimationCallback callback =
                (android.window.OnBackAnimationCallback) BackCallbacks.create(host.owner, host.mounter);
        long[] appHad = new long[1];
        onMain(() -> {
            stacks().add(host.stack);
            host.pressed = null;
            appHad[0] = appEvents().get(1);
        });
        try {
            onMain(() -> {
                callback.onBackStarted(new android.window.BackEvent(0, 500, 0, android.window.BackEvent.EDGE_LEFT));
                callback.onBackProgressed(new android.window.BackEvent(0, 500, 0.4f, android.window.BackEvent.EDGE_LEFT));
                require(host.stack.flight() != null, "the gesture moves the page");
                if (listener) appEvents().put(1, appHad[0] | (1L << Native.BACK_PRESS));
                else host.screens[PAGE].preventBack = true;
            });
            await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
            onMain(callback::onBackInvoked);
            onMain(() -> require(Boolean.TRUE.equals(host.pressed), "the press was handled ("
                    + host.pressed + ")"));
            await(() -> host.stack.flight() == null);
            settled(PAGE);
            onMain(() -> {
                require(host.stack.top() == host.screens[PAGE] && host.stack.popped.isEmpty(), "the page stays");
                for (int id : new int[] {HERO_A, HERO_B, SOURCE_A, SOURCE_B}) {
                    require(host.views[id].getTransitionAlpha() == 1, "view " + id + " shows again");
                }
            });
        } finally {
            onMain(() -> {
                host.screens[PAGE].preventBack = false;
                if (appHad[0] == 0) appEvents().delete(1);
                else appEvents().put(1, appHad[0]);
                stacks().remove(host.stack);
            });
        }
        nothingSent("a release that pops nothing");
    }

    /**
     * The stack leaves the window while the finger drags (its view moved to another activity), where the gesture
     * may never hear its end: it is given up at once, the views shown again.
     */
    private void detachedDuringGesture() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        sent();
        onMain(() -> {
            host.stack.backStarted();
            host.stack.backProgressed(0.4f);
        });
        await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
        onMain(() -> {
            android.view.ViewGroup root = (android.view.ViewGroup) host.stack.getParent();
            root.removeView(host.stack);
            try {
                require(host.stack.flight() == null, "the flight ends");
                require(host.screens[PAGE].getAlpha() == 1, "the page is back in place");
                for (int id : new int[] {HERO_A, HERO_B, SOURCE_A, SOURCE_B}) {
                    require(host.views[id].getTransitionAlpha() == 1, "view " + id + " shows again");
                }
            } finally {
                root.addView(host.stack, new FrameLayout.LayoutParams(-1, -1));
            }
        });
        settled(PAGE);
        nothingSent("a gesture given up out of the window");
    }

    /**
     * The stack leaves the window while the back button's heroes fly: the pop ends at once, the page gone, the
     * views shown again, the core told the heroes are back and the page dismissed.
     */
    private void detachedDuringBackButtonFlight() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        sent();
        onMain(host.stack::pop);
        await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
        onMain(() -> {
            android.view.ViewGroup root = (android.view.ViewGroup) host.stack.getParent();
            root.removeView(host.stack);
            try {
                require(host.stack.flight() == null, "the flight ends");
                require(host.stack.indexOfChild(host.screens[PAGE]) < 0, "the pop ends at once");
                require(host.sent.equals(List.of(returned(PAGE), dismissed(PAGE))),
                        "the signal, then the dismissal (" + host.sent + ")");
                host.sent.clear();
                for (int id : new int[] {HERO_A, HERO_B, SOURCE_A, SOURCE_B}) {
                    require(host.views[id].getTransitionAlpha() == 1, "view " + id + " shows again");
                }
            } finally {
                root.addView(host.stack, new FrameLayout.LayoutParams(-1, -1));
            }
        });
        settled(LIST);
        nothingSent("the end of a pop out of the window");
    }

    /**
     * The app deletes the page (and a hero in it) while it still shows leaving: during the back button's flight
     * after the app popped it, or ({@code gesture}) while the finger drags it after the app took it out. Its views
     * stay in place until it is gone (before, the page vanished at once, and the views its heroes hold with it).
     */
    private void deletedWhileShown(boolean gesture) throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        sent();
        View page = host.screens[PAGE], hero = host.views[HERO_A];
        android.view.ViewGroup heroParent = (android.view.ViewGroup) hero.getParent();
        onMain(() -> {
            if (gesture) {
                host.stack.backStarted();
                host.stack.backProgressed(0.3f);
            } else {
                host.stack.pop();
            }
        });
        await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
        // As the mounter's own stacks are.
        onMain(() -> stacks().add(host.stack));
        try {
            onMain(() -> {
                // The app takes the page out, then deletes its views (here, the page and one hero).
                host.stack.screens.remove((Integer) PAGE);
                host.stack.popped.remove((Integer) PAGE);
                host.stack.reconcile();
                deleteBatch(HERO_A, PAGE);
                require(host.stack.indexOfChild(page) >= 0, "the page stays while it leaves");
                require(hero.getParent() == heroParent && hero.isAttachedToWindow(), "the hero stays in it");
                if (gesture) {
                    host.stack.backProgressed(0.6f);
                    require(near(page.getAlpha(), 0.4f), "the page still follows the finger");
                    require(host.stack.backInvoked(), "letting go ends the app's pop");
                }
            });
            settled(LIST);
            await(() -> host.stack.flight() == null);
            onMain(() -> {
                require(host.stack.indexOfChild(page) < 0, "the page is gone once it left");
                require(hero.getParent() == null, "the deleted hero is taken down once its page left");
                require(host.views[SOURCE_A].getTransitionAlpha() == 1, "the source shows");
            });
        } finally {
            onMain(() -> {
                stacks().remove(host.stack);
                // Back as the next scenario expects them.
                host.mounter.views.put(PAGE, host.screens[PAGE]);
                host.mounter.views.put(HERO_A, hero);
                if (hero.getParent() == null) heroParent.addView(hero, 0);
            });
        }
        nothingSent("a page the app took out and deleted");
    }

    /**
     * The app takes out a page without heroes while the finger drags it, then deletes a view in it: the view stays
     * in place while the page follows the finger and leaves (before, it vanished at once), and goes once the page
     * left, the stack then keeping nothing.
     */
    private void deletedPageWithoutHeroes() throws Exception {
        routes(LIST, DETAIL);
        settled(DETAIL);
        sent();
        View box = host.views[DETAIL_BOX];
        Placed at = new Placed(box);
        onMain(() -> {
            stacks().add(host.stack);
            host.stack.backStarted();
            host.stack.backProgressed(0.3f);
            require(host.screens[DETAIL].getTranslationX() > 0, "the page follows the finger");
            require(host.stack.flight() == null, "nothing flies");
        });
        try {
            onMain(() -> {
                setRoutes(LIST);
                deleteBatch(DETAIL_BOX);
                require(box.getParent() == at.parent && box.isAttachedToWindow(), "the deleted view stays while its page leaves");
                host.stack.backProgressed(0.6f);
                require(box.getParent() == at.parent, "it stays while the page follows the finger");
                require(host.stack.backInvoked(), "letting go ends the app's pop");
                require(box.getParent() == at.parent, "it stays while the page goes on leaving");
            });
            settled(LIST);
            await(() -> host.stack.getChildCount() == 1);
            onMain(() -> {
                require(box.getParent() == null, "the deleted view is taken down once its page left");
                require(!host.stack.keepsAny(), "the stack keeps no page once it left");
            });
        } finally {
            onMain(() -> {
                stacks().remove(host.stack);
                at.restore(host, DETAIL_BOX);
            });
        }
        nothingSent("a page without heroes the app took out and deleted");
    }

    /**
     * The app takes the dragged page out and deletes a view in it, then goes back itself ({@code Command::Back})
     * with a pop that runs no animation: the dragged page leaves at once and the view with it (before, the view
     * waited for another change of a stack, its page gone).
     */
    private void appGoesBackAfterDeletingTheDraggedPage() throws Exception {
        routes(PAGE, LIST, DETAIL);
        settled(DETAIL);
        sent();
        View box = host.views[DETAIL_BOX];
        Placed at = new Placed(box);
        onMain(() -> {
            stacks().add(host.stack);
            host.screens[LIST].animation = 2;
            host.stack.backStarted();
            host.stack.backProgressed(0.4f);
        });
        try {
            onMain(() -> {
                setRoutes(PAGE, LIST);
                deleteBatch(DETAIL_BOX);
                require(box.getParent() == at.parent, "the deleted view stays while its page leaves");
                host.stack.back();
                require(host.stack.indexOfChild(host.screens[DETAIL]) < 0, "the dragged page leaves");
                require(box.getParent() == null, "the deleted view goes with it");
                require(host.stack.top() == host.screens[PAGE], "the app's back pops the page it uncovered");
                require(host.stack.backInvoked(), "letting go pops nothing more");
            });
            settled(PAGE);
        } finally {
            onMain(() -> {
                host.screens[LIST].animation = 0;
                stacks().remove(host.stack);
                at.restore(host, DETAIL_BOX);
            });
        }
        require(sent().equals(List.of(dismissed(LIST))), "only the page the app's back popped is dismissed");
    }

    /**
     * The app takes the page out during the back button's flight and deletes it, a stack nested in it and views
     * around that stack; a push then cuts the flight short. Taking the inner stack down takes it out of the window,
     * which takes down what was deleted again: each view goes once, and nothing fails (before, the first pass went
     * on over a list the second emptied).
     */
    private void nestedStackInDeletedPage() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        Box pageRoot = host.screens[PAGE].root;
        StackBox inner = new StackBox(host, host.mounter, INNER_STACK);
        onMain(() -> {
            host.mounter.views.put(INNER_STACK, inner);
            HostActivity.frame(inner, 0, 0, 10, 10);
            pageRoot.addView(inner);
        });
        View page = host.screens[PAGE], a = host.views[HERO_A], b = host.views[HERO_B];
        Placed atA = new Placed(a), atB = new Placed(b);
        sent();
        onMain(host.stack::pop);
        await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
        onMain(() -> {
            stacks().add(host.stack);
            stacks().add(inner);
        });
        try {
            onMain(() -> {
                require(inner.isAttachedToWindow(), "the inner stack shows");
                host.stack.screens.remove((Integer) PAGE);
                host.stack.popped.remove((Integer) PAGE);
                host.stack.reconcile();
                // A subtree released at once: parents first.
                deleteBatch(PAGE, HERO_A, INNER_STACK, HERO_B);
                require(inner.getParent() == pageRoot && a.getParent() == atA.parent && b.getParent() == atB.parent,
                        "the page's views stay while it leaves");
                // The app pushes a page: the pop is cut short, its page still in the stack.
                setRoutes(LIST, DETAIL);
                require(host.stack.flight() == null, "the flight ends");
                require(host.stack.indexOfChild(page) < 0, "the deleted page is taken down");
                require(inner.getParent() == null && a.getParent() == null && b.getParent() == null,
                        "the views deleted in it are taken down");
            });
            settled(DETAIL);
        } finally {
            onMain(() -> {
                stacks().remove(host.stack);
                stacks().remove(inner);
                host.mounter.views.remove(INNER_STACK);
                if (inner.getParent() != null) pageRoot.removeView(inner);
                host.mounter.views.put(PAGE, host.screens[PAGE]);
                atA.restore(host, HERO_A);
                atB.restore(host, HERO_B);
            });
        }
        nothingSent("a page the app took out during its flight and deleted");
    }

    /**
     * The app stops (the view destroyed, or another app replacing it) while views it deleted still show in a page
     * that leaves: they are taken down with the app's other views, not once the page is gone.
     */
    private void appStopsWhileDeletedViewsShow() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        sent();
        View hero = host.views[HERO_A];
        Placed at = new Placed(hero);
        onMain(host.stack::pop);
        await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
        onMain(() -> stacks().add(host.stack));
        try {
            onMain(() -> {
                host.stack.screens.remove((Integer) PAGE);
                host.stack.popped.remove((Integer) PAGE);
                host.stack.reconcile();
                deleteBatch(HERO_A);
                require(hero.getParent() == at.parent, "the deleted hero stays while its page leaves");
                host.mounter.destroyComponents();
                require(hero.getParent() == null, "the deleted hero goes with the app");
            });
            settled(LIST);
            await(() -> host.stack.flight() == null);
        } finally {
            onMain(() -> {
                stacks().remove(host.stack);
                at.restore(host, HERO_A);
            });
        }
    }

    /**
     * The app deletes a playing video in a page that still shows leaving: it stays drawn, stopped and silent (before,
     * it played on, heard, until the page was gone), and is let go once the page left.
     */
    private void videoInDeletedPage() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        Box pageRoot = host.screens[PAGE].root;
        File sound = tone(new File(host.getCacheDir(), "tone.wav"));
        VideoBox video = new VideoBox(host, host.mounter, host.owner, VIDEO);
        onMain(() -> {
            host.mounter.views.put(VIDEO, video);
            HostActivity.frame(video, 0, 0, 40, 40);
            pageRoot.addView(video);
            video.configure(android.net.Uri.fromFile(sound).toString(), null, false, false, 1, 1, true, 1, false,
                    250, 0);
        });
        try {
            await(video::isPlaying);
            sent();
            onMain(host.stack::pop);
            await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
            onMain(() -> stacks().add(host.stack));
            onMain(() -> {
                host.stack.screens.remove((Integer) PAGE);
                host.stack.popped.remove((Integer) PAGE);
                host.stack.reconcile();
                deleteBatch(VIDEO);
                require(video.getParent() == pageRoot, "the deleted video stays while its page leaves");
                require(!video.isPlaying(), "it stops");
                require(video.getAudioSessionId() != 0, "it keeps its player (and frame) until it is taken down");
            });
            Thread.sleep(300);
            onMain(() -> require(!video.isPlaying(), "it stays stopped"));
            settled(LIST);
            await(() -> host.stack.flight() == null);
            onMain(() -> require(video.getParent() == null && video.getAudioSessionId() == 0,
                    "it is let go once its page left"));
        } finally {
            onMain(() -> {
                stacks().remove(host.stack);
                host.mounter.views.remove(VIDEO);
                if (video.getParent() != null) pageRoot.removeView(video);
                video.destroy();
                host.mounter.views.put(PAGE, host.screens[PAGE]);
            });
        }
        nothingSent("a page the app took out during its flight");
    }

    /**
     * The app deletes a video it just gave its source, in a page that still shows leaving: the video, still
     * loading, does not tell the app it loaded once it is ready (before, the deleted node heard its load).
     */
    private void loadingVideoInDeletedPage() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        Box pageRoot = host.screens[PAGE].root;
        File sound = tone(new File(host.getCacheDir(), "tone.wav"));
        VideoBox video = new VideoBox(host, host.mounter, host.owner, VIDEO);
        sent();
        onMain(() -> stacks().add(host.stack));
        try {
            // In one turn of the main thread: the player prepares only after it.
            onMain(() -> {
                host.mounter.views.put(VIDEO, video);
                HostActivity.frame(video, 0, 0, 40, 40);
                pageRoot.addView(video);
                video.configure(android.net.Uri.fromFile(sound).toString(), null, false, false, 1, 1, true, 1, false,
                        250, 0);
                host.stack.pop();
                host.stack.screens.remove((Integer) PAGE);
                host.stack.popped.remove((Integer) PAGE);
                host.stack.reconcile();
                deleteBatch(VIDEO);
                require(video.getParent() == pageRoot, "the deleted video stays while its page leaves");
            });
            Thread.sleep(1500);
            onMain(() -> require(!video.isPlaying(), "it does not play"));
            nothingSent("a deleted video once it loads");
            settled(LIST);
            await(() -> host.stack.flight() == null);
            onMain(() -> require(video.getParent() == null, "it is let go once its page left"));
        } finally {
            onMain(() -> {
                stacks().remove(host.stack);
                host.mounter.views.remove(VIDEO);
                if (video.getParent() != null) pageRoot.removeView(video);
                video.destroy();
                host.mounter.views.put(PAGE, host.screens[PAGE]);
            });
        }
        nothingSent("a page the app took out during its flight");
    }

    /** What a web view deleted in a page that leaves has ({@link #webInDeletedPage}). */
    private static final int WEB_SCRIPTED = 0, WEB_UNSCRIPTED = 1, WEB_SIZELESS = 2;

    /**
     * The app takes out the page the finger drags back and deletes a web view playing sound in it. One that shows,
     * with scripts or without, stops at once, and a still of its page shows in its place until the page left
     * (before, it played on, heard, until the page was gone; without scripts nothing could pause it). Of one with no
     * size no still can be had: it stops at once all the same, its sound playing in a frame and its scripts off, and
     * its box shows nothing of it. Either is let go once the page left.
     */
    private void webInDeletedPage(int kind) throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        Box pageRoot = host.screens[PAGE].root;
        File sound = tone(new File(host.getCacheDir(), "tone.wav"));
        String audio = android.util.Base64.encodeToString(java.nio.file.Files.readAllBytes(sound.toPath()),
                android.util.Base64.NO_WRAP);
        String player = "<audio id=a loop autoplay src='data:audio/wav;base64," + audio + "'></audio>";
        boolean scripted = kind == WEB_SCRIPTED, frozen = kind != WEB_SIZELESS;
        // With no size, the sound plays in a frame, where no script of the page's document reached.
        String html = "<body style='margin: 0; background: #00a000'>"
                + (frozen ? player : "<iframe srcdoc=\"" + player + "\"></iframe>") + "</body>";
        int size = frozen ? 80 : 0;
        android.media.AudioManager speaker = host.getSystemService(android.media.AudioManager.class);
        AtomicReference<WebBox> made = new AtomicReference<>();
        // A web view is made on the main thread.
        onMain(() -> made.set((WebBox) WebBox.make(host, host.mounter, WEB)));
        WebBox web = made.get();
        onMain(() -> {
            host.mounter.views.put(WEB, web);
            HostActivity.frame(web, 0, 0, size, size);
            pageRoot.addView(web);
            web.configure(new Object[] {2, html, "https://nsh.test/"}, null, null, null, true, scripted, false, false,
                    null, null, false);
        });
        String state = "(function () { var a = document.getElementById('a');"
                + " return !a ? 'none' : (a.paused ? 'paused' : a.currentTime > 0 ? 'playing' : 'starting'); })()";
        Bitmap[] still = {null};
        try {
            if (scripted) {
                long deadline = SystemClock.uptimeMillis() + 10000;
                while (!"\"playing\"".equals(script(web, state))) {
                    require(SystemClock.uptimeMillis() < deadline, "the page plays (" + script(web, state) + ")");
                    Thread.sleep(100);
                }
            }
            await(speaker::isMusicActive);
            sent();
            onMain(() -> {
                stacks().add(host.stack);
                host.stack.backStarted();
                host.stack.backProgressed(0.3f);
            });
            await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
            android.webkit.WebView view = webView(web);
            onMain(() -> {
                require(view.getUrl() != null, "the web view has its page");
                host.stack.screens.remove((Integer) PAGE);
                host.stack.popped.remove((Integer) PAGE);
                host.stack.reconcile();
                deleteBatch(WEB);
                require(web.getParent() == pageRoot, "the deleted web view's box stays while its page leaves");
                // Destroying the web view ends its media, so the batch must have done it, whatever the device's load;
                // a destroyed web view has no URL.
                String url = view.getUrl();
                require(url == null, "its sound stops at once: the batch destroys its web view (" + url + ")");
            });
            soundStops(speaker);
            if (frozen) {
                onMain(() -> {
                    View shown = web.getChildAt(0);
                    require(web.getChildCount() == 1 && shown instanceof Frozen,
                            "a still of its page takes the web view's place (" + shown + ")");
                    still[0] = ((Frozen) shown).still();
                });
                Bitmap shot = shot(scripted ? "web-frozen" : "web-frozen-unscripted");
                onMain(() -> {
                    int shown = pixel(shot, origin(), 40, 40);
                    require(Color.green(shown) - Color.red(shown) > 60, "its still shows its page (" + hex(shown) + ")");
                });
            } else {
                onMain(() -> require(web.getChildCount() == 0,
                        "with no still, the box shows nothing of it (" + web.getChildAt(0) + ")"));
            }
            onMain(() -> require(host.stack.backInvoked(), "letting go ends the app's pop"));
            settled(LIST);
            await(() -> host.stack.flight() == null);
            onMain(() -> require(web.getParent() == null, "it is let go once its page left"));
            if (frozen) await(still[0]::isRecycled);
        } finally {
            onMain(() -> {
                stacks().remove(host.stack);
                host.mounter.views.remove(WEB);
                if (web.getParent() != null) pageRoot.removeView(web);
                web.destroy();
                host.mounter.views.put(PAGE, host.screens[PAGE]);
            });
        }
        nothingSent("a page the app took out during the gesture");
    }

    /** The web view a box shows. */
    private static android.webkit.WebView webView(WebBox box) {
        try {
            java.lang.reflect.Field field = WebBox.class.getDeclaredField("web");
            field.setAccessible(true);
            return (android.webkit.WebView) field.get(box);
        } catch (ReflectiveOperationException error) {
            throw new AssertionError(error);
        }
    }

    /**
     * Waits until the system plays no music. A deleted web view's player stops once the web view is destroyed, but
     * the system plays out what it was already given first, which on a loaded device takes from a fraction of a
     * second to well over one: only a wait bounded far above that tells sound that stops from sound that plays on.
     */
    private static void soundStops(android.media.AudioManager speaker) throws InterruptedException {
        long from = SystemClock.uptimeMillis();
        while (speaker.isMusicActive()) {
            long heard = SystemClock.uptimeMillis() - from;
            // The playing configurations are read only on failure: each read is a call into the system's audio
            // service, which is busy stopping the player meanwhile.
            if (heard >= 5000) {
                throw new AssertionError("its sound stops (still heard " + heard + " ms after the batch that deleted"
                        + " it, playing " + speaker.getActivePlaybackConfigurations() + ")");
            }
            Thread.sleep(20);
        }
    }

    /** What {@code script} gives in the web view's page, as JSON. */
    private String script(WebBox box, String script) throws Exception {
        android.webkit.WebView view = webView(box);
        AtomicReference<String> out = new AtomicReference<>();
        CountDownLatch done = new CountDownLatch(1);
        onMain(() -> view.evaluateJavascript(script, result -> {
            out.set(result);
            done.countDown();
        }));
        require(done.await(5, TimeUnit.SECONDS), "the page answers");
        return out.get();
    }

    /** What a native component deleted in a page that leaves shows ({@link #componentInDeletedPage}). */
    private static final int COMPONENT_SHOWN = 0, COMPONENT_SURFACE = 1, COMPONENT_HIDDEN = 2, COMPONENT_FAST = 3;

    /**
     * The app deletes a native component in a page the finger drags back: the component hears at once that its
     * element is gone (it has no pause: a camera or a player it ran would otherwise go on until the page was gone)
     * and is told once. Its view goes with it, and a still of what it showed, its texture view's frame included,
     * shows in the box until the page left: one as large as the page is drawn smaller, it and its texture view's
     * frame read back at most a quarter of the screen's pixels at 60 Hz and half that at 120 Hz, and stretched over
     * the box. With a surface view in it no still
     * can be had: the box shows nothing of the component meanwhile. A tab bar out of sight has no still, and its box
     * goes on drawing nothing of its own.
     */
    private void componentInDeletedPage(int kind) throws Exception {
        boolean shows = kind == COMPONENT_SHOWN || kind == COMPONENT_FAST;
        routes(LIST, PAGE);
        settled(PAGE);
        Box pageRoot = host.screens[PAGE].root;
        int[] destroyed = {0};
        FrameLayout own = new FrameLayout(host);
        View[] textureView = {null};
        CountDownLatch drawn = new CountDownLatch(1);
        AtomicReference<NshComponent> made = new AtomicReference<>();
        // A shown component fills the page; the others are small.
        int[] size = {80, 80};
        onMain(() -> {
            if (shows) {
                size[0] = pageRoot.getWidth();
                size[1] = pageRoot.getHeight();
            }
            if (kind == COMPONENT_HIDDEN) {
                made.set(new TabBarComponent(host, new NshComponentContext(host.owner, COMPONENT), () -> false,
                        host.mounter.images));
                made.get().view().setVisibility(View.GONE);
                drawn.countDown();
                return;
            }
            if (kind == COMPONENT_SURFACE) {
                own.addView(new android.view.SurfaceView(host), new FrameLayout.LayoutParams(-1, -1));
                drawn.countDown();
            } else {
                View red = new View(host);
                red.setBackgroundColor(0xffff0000);
                own.addView(red, new FrameLayout.LayoutParams(size[0] / 2, -1, android.view.Gravity.LEFT));
                android.view.TextureView texture = new android.view.TextureView(host);
                texture.setSurfaceTextureListener(new android.view.TextureView.SurfaceTextureListener() {
                    @Override public void onSurfaceTextureAvailable(android.graphics.SurfaceTexture st, int w, int h) {
                        android.view.Surface s = new android.view.Surface(st);
                        android.graphics.Canvas c = s.lockCanvas(null);
                        c.drawColor(0xff0000ff);
                        s.unlockCanvasAndPost(c);
                        s.release();
                        drawn.countDown();
                    }

                    @Override public void onSurfaceTextureSizeChanged(android.graphics.SurfaceTexture st, int w,
                                                                       int h) {}

                    @Override public boolean onSurfaceTextureDestroyed(android.graphics.SurfaceTexture st) {
                        return true;
                    }

                    @Override public void onSurfaceTextureUpdated(android.graphics.SurfaceTexture st) {}
                });
                own.addView(texture, new FrameLayout.LayoutParams(size[0] / 2, -1, android.view.Gravity.RIGHT));
                textureView[0] = texture;
                // Its parent fades it: the still shows as faded.
                own.setAlpha(0.8f);
            }
            made.set(new NshComponent() {
                @Override public View view() {
                    return own;
                }

                @Override public void setProp(String name, Object value) {}

                @Override public void destroy() {
                    destroyed[0]++;
                }
            });
        });
        NshComponent component = made.get();
        View view = component.view();
        ComponentBox box = new ComponentBox(host, host.mounter, COMPONENT);
        onMain(() -> {
            host.mounter.views.put(COMPONENT, box);
            HostActivity.frame(box, 0, 0, size[0], size[1]);
            pageRoot.addView(box);
            box.attach(component);
            // The element's look, which a bar out of sight leaves undrawn.
            if (kind == COMPONENT_HIDDEN) box.setBackgroundColor(0xffff0000);
        });
        Bitmap[] still = {null};
        try {
            require(drawn.await(5, TimeUnit.SECONDS), "the component draws");
            sent();
            onMain(() -> {
                stacks().add(host.stack);
                host.stack.backStarted();
                host.stack.backProgressed(0.3f);
            });
            await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
            onMain(() -> {
                host.stack.screens.remove((Integer) PAGE);
                host.stack.popped.remove((Integer) PAGE);
                host.stack.reconcile();
                long fast;
                try {
                    Frozen.refreshRate = 60;
                    long budget = Frozen.budget(box);
                    Frozen.refreshRate = kind == COMPONENT_FAST ? 120 : 60;
                    fast = Frozen.budget(box);
                    if (kind == COMPONENT_FAST) {
                        require(Math.abs(fast * 2 - budget) <= 2,
                                "a 120 Hz display halves the budget (" + fast + " of " + budget + ")");
                    }
                    deleteBatch(COMPONENT);
                } finally {
                    Frozen.refreshRate = 0;
                }
                require(box.getParent() == pageRoot, "the deleted component's box stays while its page leaves");
                if (kind != COMPONENT_HIDDEN) {
                    require(destroyed[0] == 1,
                            "the component hears at once that its element is gone (" + destroyed[0] + ")");
                }
                require(view.getParent() == null, "its view goes with it");
                View shown = box.getChildAt(0);
                if (shows) {
                    require(box.getChildCount() == 1 && shown instanceof Frozen,
                            "a still of its view takes its place (" + shown + ")");
                    require(shown.getAlpha() == 0.8f, "its still is as faded as the view (" + shown.getAlpha() + ")");
                    still[0] = ((Frozen) shown).still();
                    long pixels = (long) still[0].getWidth() * still[0].getHeight();
                    // The texture view's frame is read back too, at most as many pixels as it shows of the still.
                    long area = (long) size[0] * size[1];
                    long frame = (long) textureView[0].getWidth() * textureView[0].getHeight();
                    double share = fast * (double) area / (area + Math.min(area, frame));
                    require(pixels <= share + 1 && pixels < area && pixels > share * 9 / 10,
                            "a still of a page-sized view holds the budget but for its texture view's frame, at most a"
                                    + " quarter of the screen's pixels at 60 Hz (" + still[0].getWidth() + "x"
                                    + still[0].getHeight() + " of " + size[0] + "x" + size[1] + ", budget " + fast
                                    + ", share " + (long) share + ")");
                    require(shown.getWidth() == box.getWidth() && shown.getHeight() == box.getHeight(),
                            "it still covers the box (" + shown.getWidth() + "x" + shown.getHeight() + ")");
                } else {
                    require(box.getChildCount() == 0, "with no still, the box shows nothing of it (" + shown + ")");
                }
            });
            if (kind != COMPONENT_SURFACE) {
                Bitmap shot = shot(kind == COMPONENT_SHOWN ? "component-frozen"
                        : kind == COMPONENT_FAST ? "component-frozen-120hz" : "component-hidden-deleted");
                onMain(() -> {
                    // Across the box, low on the page, under no hero in flight: a still drawn smaller still reaches
                    // its far side.
                    float y = size[1] * 0.9f, leftX = size[0] / 4f, rightX = size[0] * 3 / 4f;
                    HeroFlight flight = host.stack.flight();
                    for (int i = 0; flight != null && i < flight.flying(); i++) {
                        RectF hero = flight.bounds(i);
                        require(!hero.contains(leftX, y) && !hero.contains(rightX, y), "no hero covers the box's samples");
                    }
                    int left = pixel(shot, origin(), leftX, y), right = pixel(shot, origin(), rightX, y);
                    if (shows) {
                        require(Color.red(left) - Color.blue(left) > 60,
                                "its still shows what its view drew (" + hex(left) + ")");
                        require(Color.blue(right) - Color.red(right) > 60,
                                "its still shows its texture view's frame (" + hex(right) + ")");
                    } else {
                        require(Color.red(left) - Color.blue(left) < 60,
                                "the box of a bar out of sight still draws nothing (" + hex(left) + ")");
                    }
                });
            }
            onMain(() -> require(host.stack.backInvoked(), "letting go ends the app's pop"));
            settled(LIST);
            await(() -> host.stack.flight() == null);
            onMain(() -> {
                require(box.getParent() == null, "the box is let go once its page left");
                require(kind == COMPONENT_HIDDEN || destroyed[0] == 1, "the component is told once (" + destroyed[0] + ")");
            });
            if (shows) await(still[0]::isRecycled);
        } finally {
            onMain(() -> {
                stacks().remove(host.stack);
                host.mounter.views.remove(COMPONENT);
                if (box.getParent() != null) pageRoot.removeView(box);
                box.destroy();
                host.mounter.views.put(PAGE, host.screens[PAGE]);
            });
        }
        nothingSent("a page the app took out during the gesture");
    }

    /** A component whose view is {@code view} and which counts in {@code destroyed[at]} how often it is destroyed. */
    private static NshComponent counted(View view, int[] destroyed, int at) {
        return new NshComponent() {
            @Override public View view() {
                return view;
            }

            @Override public void setProp(String name, Object value) {}

            @Override public void destroy() {
                destroyed[at]++;
            }
        };
    }

    /** A box holding a component whose view is a red fill, framed in {@code parent} (main thread). */
    private ComponentBox redComponent(Box parent, int id, int x, int y, int w, int h, int[] destroyed, int at) {
        View red = new View(host);
        red.setBackgroundColor(0xffff0000);
        ComponentBox box = new ComponentBox(host, host.mounter, id);
        host.mounter.views.put(id, box);
        HostActivity.frame(box, x, y, w, h);
        parent.addView(box);
        box.attach(counted(red, destroyed, at));
        return box;
    }

    /**
     * The app deletes twenty native components, each an eighth of the page, then a page-sized web view playing sound
     * over them, in the page the finger drags back, in one batch. The view that shows most is served first: the web
     * view, deleted last, has the still, within the frame's budget, and the components past it have none and stop at
     * once all the same, each told once (before, each view drew a still of its own, on the main thread, the page's
     * twenty more than twice the screen's pixels; then the views deleted first took the budget, the web view none).
     */
    private void manyInDeletedPage() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        Box pageRoot = host.screens[PAGE].root;
        File sound = tone(new File(host.getCacheDir(), "tone.wav"));
        String audio = android.util.Base64.encodeToString(java.nio.file.Files.readAllBytes(sound.toPath()),
                android.util.Base64.NO_WRAP);
        String html = "<body style='margin: 0; background: #00a000'>"
                + "<audio loop autoplay src='data:audio/wav;base64," + audio + "'></audio></body>";
        android.media.AudioManager speaker = host.getSystemService(android.media.AudioManager.class);
        int[] destroyed = new int[MANY_COUNT];
        ComponentBox[] boxes = new ComponentBox[MANY_COUNT];
        AtomicReference<WebBox> made = new AtomicReference<>();
        onMain(() -> {
            // Two columns of four rows, each an eighth of the page, the later ones over the earlier.
            int w = pageRoot.getWidth() / 2, h = pageRoot.getHeight() / 4;
            for (int i = 0; i < MANY_COUNT; i++) {
                boxes[i] = redComponent(pageRoot, MANY + i, (i % 2) * w, (i / 2 % 4) * h, w, h, destroyed, i);
            }
            WebBox web = (WebBox) WebBox.make(host, host.mounter, MANY_WEB);
            host.mounter.views.put(MANY_WEB, web);
            HostActivity.frame(web, 0, 0, pageRoot.getWidth(), pageRoot.getHeight());
            pageRoot.addView(web);
            web.configure(new Object[] {2, html, "https://nsh.test/"}, null, null, null, true, false, false, false,
                    null, null, false);
            made.set(web);
        });
        WebBox web = made.get();
        android.webkit.WebView view = webView(web);
        List<Bitmap> stills = new ArrayList<>();
        try {
            await(() -> boxes[MANY_COUNT - 1].getChildAt(0).getWidth() > 0);
            await(speaker::isMusicActive);
            sent();
            onMain(() -> {
                stacks().add(host.stack);
                host.stack.backStarted();
                host.stack.backProgressed(0.3f);
            });
            await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
            onMain(() -> {
                require(view.getUrl() != null, "the web view has its page");
                host.stack.screens.remove((Integer) PAGE);
                host.stack.popped.remove((Integer) PAGE);
                host.stack.reconcile();
                long budget;
                int[] ids = new int[MANY_COUNT + 1];
                for (int i = 0; i < MANY_COUNT; i++) ids[i] = MANY + i;
                ids[MANY_COUNT] = MANY_WEB;
                try {
                    Frozen.refreshRate = 60;
                    budget = Frozen.budget(pageRoot);
                    deleteBatch(ids);
                } finally {
                    Frozen.refreshRate = 0;
                }
                String url = view.getUrl();
                require(url == null, "its sound stops at once: the batch destroys its web view (" + url + ")");
                View webShown = web.getChildAt(0);
                require(web.getChildCount() == 1 && webShown instanceof Frozen,
                        "the page-sized web view, deleted last, has a still (" + webShown + ")");
                Bitmap webStill = ((Frozen) webShown).still();
                stills.add(webStill);
                long pixels = (long) webStill.getWidth() * webStill.getHeight();
                require(pixels <= budget && pixels > budget * 9 / 10, "its still holds the frame's budget (" + pixels
                        + " of " + budget + ")");
                for (int i = 0; i < MANY_COUNT; i++) {
                    ComponentBox box = boxes[i];
                    require(box.getParent() == pageRoot, "a deleted component's box stays while its page leaves");
                    require(destroyed[i] == 1, "component " + i + " hears at once that its element is gone ("
                            + destroyed[i] + ")");
                    View shown = box.getChildAt(0);
                    require(box.getChildCount() == 0, "component " + i + ", past the budget, has no still and shows"
                            + " nothing of it (" + shown + ")");
                }
            });
            soundStops(speaker);
            onMain(() -> require(host.stack.backInvoked(), "letting go ends the app's pop"));
            settled(LIST);
            await(() -> host.stack.flight() == null);
            onMain(() -> {
                for (int i = 0; i < MANY_COUNT; i++) {
                    require(boxes[i].getParent() == null, "box " + i + " is let go once its page left");
                    require(destroyed[i] == 1, "component " + i + " is told once (" + destroyed[i] + ")");
                }
                require(web.getParent() == null, "the web view's box is let go once its page left");
            });
            for (Bitmap still : stills) await(still::isRecycled);
        } finally {
            onMain(() -> {
                stacks().remove(host.stack);
                for (int i = 0; i < MANY_COUNT; i++) {
                    host.mounter.views.remove(MANY + i);
                    if (boxes[i] == null) continue;
                    if (boxes[i].getParent() != null) pageRoot.removeView(boxes[i]);
                    boxes[i].destroy();
                }
                host.mounter.views.remove(MANY_WEB);
                if (web.getParent() != null) pageRoot.removeView(web);
                web.destroy();
                host.mounter.views.put(PAGE, host.screens[PAGE]);
            });
        }
        nothingSent("a page the app took out during the gesture");
    }

    /** A listener filling a texture view's surface blue once it has one, counting {@code drawn} down. */
    private static android.view.TextureView.SurfaceTextureListener blue(CountDownLatch drawn) {
        return new android.view.TextureView.SurfaceTextureListener() {
            @Override public void onSurfaceTextureAvailable(android.graphics.SurfaceTexture st, int w, int h) {
                android.view.Surface s = new android.view.Surface(st);
                android.graphics.Canvas c = s.lockCanvas(null);
                c.drawColor(0xff0000ff);
                s.unlockCanvasAndPost(c);
                s.release();
                drawn.countDown();
            }

            @Override public void onSurfaceTextureSizeChanged(android.graphics.SurfaceTexture st, int w, int h) {}

            @Override public boolean onSurfaceTextureDestroyed(android.graphics.SurfaceTexture st) {
                return true;
            }

            @Override public void onSurfaceTextureUpdated(android.graphics.SurfaceTexture st) {}
        };
    }

    /**
     * The app deletes two small web views and twenty-five small components, each showing a texture view, then ten
     * small components without one, in the page the finger drags back, in two mount batches of one frame. However
     * small, a web view's still takes a while to draw and a still reading a texture view back waits for the GPU: the
     * frame draws one still of a web view and two that read texture views back, and every still counts at least a
     * thirty-second of the screen's pixels, its read-backs on top, so the plain components have a few of what is
     * left. The views past that have none and stop at once all the same, each component told once. Before, each batch
     * had a budget of its own, in pixels only: twenty-five read-backs and a still for each view. A component deleted
     * in the next frame has a still again.
     */
    private void texturedInDeletedPage() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        Box pageRoot = host.screens[PAGE].root;
        int count = TEXTURED_COUNT + 1;
        int[] destroyed = new int[count + PLAIN_COUNT];
        ComponentBox[] boxes = new ComponentBox[count + PLAIN_COUNT];
        WebBox[] webs = new WebBox[2];
        // The size each texture view was read back at.
        List<int[]> readBacks = new ArrayList<>();
        CountDownLatch drawn = new CountDownLatch(count);
        onMain(() -> {
            // Five columns of a sixth of the page's width; the next frame's component and the web views in a sixth row.
            int s = pageRoot.getWidth() / 6;
            for (int i = 0; i < count; i++) {
                android.view.TextureView texture = new android.view.TextureView(host) {
                    @Override public Bitmap getBitmap(int width, int height) {
                        readBacks.add(new int[] {width, height});
                        return super.getBitmap(width, height);
                    }
                };
                texture.setSurfaceTextureListener(blue(drawn));
                FrameLayout own = new FrameLayout(host);
                own.addView(texture, new FrameLayout.LayoutParams(-1, -1));
                ComponentBox box = new ComponentBox(host, host.mounter, TEXTURED + i);
                host.mounter.views.put(TEXTURED + i, box);
                HostActivity.frame(box, (i % 5) * s, (i / 5) * s, s, s);
                pageRoot.addView(box);
                box.attach(counted(own, destroyed, i));
                boxes[i] = box;
            }
            // In the seventh and eighth rows.
            for (int i = 0; i < PLAIN_COUNT; i++) {
                boxes[count + i] = redComponent(pageRoot, PLAIN + i, (i % 5) * s, (6 + i / 5) * s, s, s, destroyed,
                        count + i);
            }
            for (int i = 0; i < webs.length; i++) {
                WebBox web = (WebBox) WebBox.make(host, host.mounter, TEXTURED_WEB + i);
                host.mounter.views.put(TEXTURED_WEB + i, web);
                HostActivity.frame(web, (2 + i) * s, 5 * s, s, s);
                pageRoot.addView(web);
                web.configure(new Object[] {2, "<body style='background: #00a000'></body>", "https://nsh.test/"}, null,
                        null, null, true, false, false, false, null, null, false);
                webs[i] = web;
            }
        });
        List<Bitmap> stills = new ArrayList<>();
        try {
            require(drawn.await(10, TimeUnit.SECONDS), "the texture views draw");
            sent();
            onMain(() -> {
                stacks().add(host.stack);
                host.stack.backStarted();
                host.stack.backProgressed(0.3f);
            });
            await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
            onMain(() -> {
                host.stack.screens.remove((Integer) PAGE);
                host.stack.popped.remove((Integer) PAGE);
                host.stack.reconcile();
                long budget, floor = Frozen.floor(pageRoot);
                // A web view first in each batch, then about half the components with texture views; the plain ones
                // last.
                int half = TEXTURED_COUNT / 2 + 1;
                int[] first = new int[half + 1], second = new int[TEXTURED_COUNT - half + 1 + PLAIN_COUNT];
                first[0] = TEXTURED_WEB;
                second[0] = TEXTURED_WEB + 1;
                for (int i = 0; i < TEXTURED_COUNT; i++) {
                    if (i < half) first[i + 1] = TEXTURED + i;
                    else second[i - half + 1] = TEXTURED + i;
                }
                for (int i = 0; i < PLAIN_COUNT; i++) second[TEXTURED_COUNT - half + 1 + i] = PLAIN + i;
                try {
                    Frozen.refreshRate = 60;
                    budget = Frozen.budget(pageRoot);
                    // Two batches in one message: one frame, one budget.
                    deleteBatch(first);
                    deleteBatch(second);
                } finally {
                    Frozen.refreshRate = 0;
                }
                long spent = 0;
                int textured = 0, web = 0, plain = 0;
                for (int i = 0; i < count + PLAIN_COUNT; i++) {
                    if (i == TEXTURED_COUNT) continue;
                    require(boxes[i].getParent() == pageRoot, "a deleted component's box stays while its page leaves");
                    require(destroyed[i] == 1, "component " + i + " hears at once that its element is gone ("
                            + destroyed[i] + ")");
                    View shown = boxes[i].getChildAt(0);
                    if (shown instanceof Frozen) {
                        if (i < TEXTURED_COUNT) textured++;
                        else plain++;
                        Bitmap still = ((Frozen) shown).still();
                        stills.add(still);
                        spent += Math.max(floor, (long) still.getWidth() * still.getHeight());
                    } else {
                        require(boxes[i].getChildCount() == 0, "with no still, the box shows nothing of it (" + shown
                                + ")");
                    }
                }
                for (WebBox box : webs) {
                    View shown = box.getChildAt(0);
                    if (shown instanceof Frozen) {
                        web++;
                        Bitmap still = ((Frozen) shown).still();
                        stills.add(still);
                        spent += Math.max(floor, (long) still.getWidth() * still.getHeight());
                    } else {
                        require(box.getChildCount() == 0, "with no still, the web view's box shows nothing of it ("
                                + shown + ")");
                    }
                }
                for (int[] size : readBacks) spent += (long) size[0] * size[1];
                require(web == 1, "the frame draws one web view's still (" + web + " of 2)");
                require(textured == 2, "the frame draws two stills that read a texture view back (" + textured
                        + " of " + TEXTURED_COUNT + ")");
                require(readBacks.size() == 2, "two texture views are read back (" + readBacks.size() + ")");
                require(plain > 0 && plain < PLAIN_COUNT, "some of the plain components have stills (" + plain
                        + " of " + PLAIN_COUNT + ")");
                require(spent <= budget, "the frame's stills, each at least " + floor + " pixels, and what they read"
                        + " back hold at most its budget (" + spent + " of " + budget + ")");
            });
            nextFrame();
            onMain(() -> {
                deleteBatch(TEXTURED + TEXTURED_COUNT);
                View shown = boxes[TEXTURED_COUNT].getChildAt(0);
                require(shown instanceof Frozen, "a component deleted in the next frame has a still again (" + shown
                        + ")");
                stills.add(((Frozen) shown).still());
                require(readBacks.size() == 3, "its texture view is read back (" + readBacks.size() + ")");
            });
            onMain(() -> require(host.stack.backInvoked(), "letting go ends the app's pop"));
            settled(LIST);
            await(() -> host.stack.flight() == null);
            onMain(() -> {
                for (int i = 0; i < count + PLAIN_COUNT; i++) {
                    require(boxes[i].getParent() == null, "box " + i + " is let go once its page left");
                    require(destroyed[i] == 1, "component " + i + " is told once (" + destroyed[i] + ")");
                }
                for (WebBox box : webs) {
                    require(box.getParent() == null, "a web view's box is let go once its page left");
                }
            });
            for (Bitmap still : stills) await(still::isRecycled);
        } finally {
            onMain(() -> {
                stacks().remove(host.stack);
                for (int i = 0; i < count + PLAIN_COUNT; i++) {
                    host.mounter.views.remove(i < count ? TEXTURED + i : PLAIN + i - count);
                    if (boxes[i] == null) continue;
                    if (boxes[i].getParent() != null) pageRoot.removeView(boxes[i]);
                    boxes[i].destroy();
                }
                for (int i = 0; i < webs.length; i++) {
                    host.mounter.views.remove(TEXTURED_WEB + i);
                    if (webs[i] == null) continue;
                    if (webs[i].getParent() != null) pageRoot.removeView(webs[i]);
                    webs[i].destroy();
                }
                host.mounter.views.put(PAGE, host.screens[PAGE]);
            });
        }
        nothingSent("a page the app took out during the gesture");
    }

    /**
     * The app deletes native components in the page the finger drags back, each held by a box that moves, scales or
     * turns it about its centre: moved half out of the window on its left, its right half shows; scaled to twice its
     * size at the window's right edge, its left three quarters; turned half a turn half out of the window on its left,
     * its left half, now on the right. Each still holds the part that shows, through the transforms of what holds the
     * view.
     */
    private void transformedInDeletedPage() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        Box pageRoot = host.screens[PAGE].root;
        int[] ids = {MOVED, SCALED, TURNED}, holders = {MOVER, SCALER, TURNER};
        int[] destroyed = new int[ids.length];
        ComponentBox[] boxes = new ComponentBox[ids.length];
        Box[] holding = new Box[ids.length];
        int[] side = {0};
        onMain(() -> {
            int w = pageRoot.getWidth(), h = pageRoot.getHeight(), s = w / 4;
            side[0] = s;
            int[][] at = {{0, h / 20}, {w - s, h * 3 / 10}, {-s / 2, h * 7 / 10}};
            for (int i = 0; i < ids.length; i++) {
                Box holder = new Box(host, host.mounter, holders[i]);
                host.mounter.views.put(holders[i], holder);
                HostActivity.frame(holder, at[i][0], at[i][1], s, s);
                pageRoot.addView(holder);
                holding[i] = holder;
                boxes[i] = redComponent(holder, ids[i], 0, 0, s, s, destroyed, i);
            }
            holding[0].setTranslationX(-s / 2f);
            holding[1].setScaleX(2);
            holding[1].setScaleY(2);
            holding[2].setRotation(180);
        });
        List<Bitmap> stills = new ArrayList<>();
        try {
            await(() -> {
                for (ComponentBox box : boxes) if (box.getChildAt(0).getWidth() <= 0) return false;
                return true;
            });
            onMain(() -> {
                int[] at = new int[2];
                pageRoot.getLocationInWindow(at);
                require(at[0] == 0 && pageRoot.getWidth() == host.getWindow().getDecorView().getWidth(),
                        "the page spans the window's width (" + at[0] + ", " + pageRoot.getWidth() + ")");
            });
            sent();
            onMain(() -> {
                stacks().add(host.stack);
                host.stack.backStarted();
                host.stack.backProgressed(0.3f);
            });
            await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
            onMain(() -> {
                host.stack.screens.remove((Integer) PAGE);
                host.stack.popped.remove((Integer) PAGE);
                host.stack.reconcile();
                try {
                    Frozen.refreshRate = 60;
                    deleteBatch(ids);
                } finally {
                    Frozen.refreshRate = 0;
                }
                int s = side[0];
                android.graphics.Rect[] expected = {
                    new android.graphics.Rect(s / 2, 0, s, s),
                    new android.graphics.Rect(0, 0, s * 3 / 4, s),
                    new android.graphics.Rect(0, 0, s / 2, s),
                };
                String[] what = {"moved half out", "scaled past the edge", "turned half a turn half out"};
                for (int i = 0; i < ids.length; i++) {
                    require(destroyed[i] == 1, "the component " + what[i] + " hears at once that its element is gone ("
                            + destroyed[i] + ")");
                    View shown = boxes[i].getChildAt(0);
                    require(shown instanceof Frozen, "the component " + what[i] + " has a still (" + shown + ")");
                    android.graphics.Rect area = ((Frozen) shown).area();
                    android.graphics.Rect e = expected[i];
                    require(Math.abs(area.left - e.left) <= 1 && Math.abs(area.top - e.top) <= 1
                                    && Math.abs(area.right - e.right) <= 1 && Math.abs(area.bottom - e.bottom) <= 1,
                            "the still of the component " + what[i] + " holds the part that shows (" + area + ", not "
                                    + e + ")");
                    stills.add(((Frozen) shown).still());
                }
            });
            onMain(() -> require(host.stack.backInvoked(), "letting go ends the app's pop"));
            settled(LIST);
            await(() -> host.stack.flight() == null);
            onMain(() -> {
                for (int i = 0; i < ids.length; i++) {
                    require(boxes[i].getParent() == null, "box " + i + " is let go once its page left");
                    require(destroyed[i] == 1, "component " + i + " is told once (" + destroyed[i] + ")");
                }
            });
            for (Bitmap still : stills) await(still::isRecycled);
        } finally {
            onMain(() -> {
                stacks().remove(host.stack);
                for (int i = 0; i < ids.length; i++) {
                    host.mounter.views.remove(ids[i]);
                    host.mounter.views.remove(holders[i]);
                    if (boxes[i] != null) {
                        if (boxes[i].getParent() instanceof android.view.ViewGroup) {
                            ((android.view.ViewGroup) boxes[i].getParent()).removeView(boxes[i]);
                        }
                        boxes[i].destroy();
                    }
                    if (holding[i] != null) pageRoot.removeView(holding[i]);
                }
                host.mounter.views.put(PAGE, host.screens[PAGE]);
            });
        }
        nothingSent("a page the app took out during the gesture");
    }

    /**
     * The app deletes, in the page the finger drags back, a web view and a component that fly as heroes and a
     * component in a box that flies: each stops at once, and the flight goes on showing its still where it showed the
     * view, not an empty box.
     */
    private void heroesFrozenInFlight() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        Box pageRoot = host.screens[PAGE].root;
        int[] destroyed = new int[2];
        AtomicReference<WebBox> madeWeb = new AtomicReference<>();
        ComponentBox[] boxes = new ComponentBox[2];
        Box[] holder = {null};
        onMain(() -> {
            int w = pageRoot.getWidth(), h = pageRoot.getHeight();
            // Each where its source lies on the list, apart from the others.
            WebBox web = (WebBox) WebBox.make(host, host.mounter, HERO_WEB);
            host.mounter.views.put(HERO_WEB, web);
            HostActivity.frame(web, w / 10, h * 6 / 10, w * 3 / 10, w * 3 / 10);
            pageRoot.addView(web);
            web.configure(new Object[] {2, "<body style='margin: 0; background: #00ffff'></body>", "https://nsh.test/"},
                    null, null, null, true, false, false, false, null, null, false);
            madeWeb.set(web);
            boxes[0] = cyanComponent(pageRoot, HERO_COMPONENT, w * 6 / 10, h * 5 / 100, w / 5, w / 5, destroyed, 0);
            Box hold = new Box(host, host.mounter, HERO_HOLDER);
            host.mounter.views.put(HERO_HOLDER, hold);
            HostActivity.frame(hold, w * 55 / 100, h * 15 / 100, w * 4 / 10, w * 4 / 10);
            pageRoot.addView(hold);
            holder[0] = hold;
            boxes[1] = cyanComponent(hold, HERO_NESTED, 0, 0, w * 4 / 10, w * 4 / 10, destroyed, 1);
        });
        WebBox web = madeWeb.get();
        links(new int[] {
            HERO_WEB, SOURCE_A, 0, 0, 0,
            HERO_COMPONENT, SOURCE_D, 0, 0, 0,
            HERO_HOLDER, SOURCE_G, 0, 0, 0,
        });
        String[] what = {"the web view", "the component", "the component in a hero"};
        List<Bitmap> stills = new ArrayList<>();
        try {
            // The web view's page drawn before the flight records it.
            long deadline = SystemClock.uptimeMillis() + 10000;
            while (true) {
                Bitmap shot = shot("heroes-frozen-ready");
                int[] at = {0};
                onMain(() -> at[0] = pixel(shot, origin(), web.getLeft() + web.getWidth() / 2f,
                        web.getTop() + web.getHeight() / 2f));
                if (isCyan(at[0])) break;
                require(SystemClock.uptimeMillis() < deadline, "the web view draws its page (" + hex(at[0]) + ")");
            }
            sent();
            onMain(() -> {
                stacks().add(host.stack);
                host.stack.backStarted();
                host.stack.backProgressed(0.3f);
            });
            await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
            onMain(() -> require(host.stack.flight().flying() == 3, "the three heroes fly ("
                    + host.stack.flight().flying() + ")"));
            Bitmap before = shot("heroes-frozen-before");
            onMain(() -> {
                for (int i = 0; i < 3; i++) {
                    RectF b = host.stack.flight().bounds(i);
                    int shown = pixel(before, origin(), b.centerX(), b.centerY());
                    require(isCyan(shown), what[i] + " flies, showing what it draws (" + hex(shown) + ")");
                }
                host.stack.screens.remove((Integer) PAGE);
                host.stack.popped.remove((Integer) PAGE);
                host.stack.reconcile();
                try {
                    Frozen.refreshRate = 60;
                    deleteBatch(HERO_HOLDER, HERO_NESTED, HERO_WEB, HERO_COMPONENT);
                } finally {
                    Frozen.refreshRate = 0;
                }
                require(host.stack.flight() != null && host.stack.flight().flying() == 3, "the flight goes on");
                View shown = web.getChildAt(0);
                require(web.getChildCount() == 1 && shown instanceof Frozen, "a still takes the web view's place ("
                        + shown + ")");
                stills.add(((Frozen) shown).still());
                for (int i = 0; i < 2; i++) {
                    require(destroyed[i] == 1, what[i + 1] + " hears at once that its element is gone ("
                            + destroyed[i] + ")");
                    shown = boxes[i].getChildAt(0);
                    require(boxes[i].getChildCount() == 1 && shown instanceof Frozen, "a still takes the place of "
                            + what[i + 1] + " (" + shown + ")");
                    stills.add(((Frozen) shown).still());
                }
            });
            Bitmap after = shot("heroes-frozen-after");
            onMain(() -> {
                for (int i = 0; i < 3; i++) {
                    RectF b = host.stack.flight().bounds(i);
                    int shown = pixel(after, origin(), b.centerX(), b.centerY());
                    require(isCyan(shown), "the flight shows the still of " + what[i] + " (" + hex(shown) + ")");
                }
            });
            onMain(() -> require(host.stack.backInvoked(), "letting go ends the app's pop"));
            settled(LIST);
            await(() -> host.stack.flight() == null);
            onMain(() -> {
                require(web.getParent() == null, "the web view's box is let go once its page left");
                for (int i = 0; i < 2; i++) {
                    require(boxes[i].getParent() == null, "the box of " + what[i + 1]
                            + " is let go once its page left");
                    require(destroyed[i] == 1, what[i + 1] + " is told once (" + destroyed[i] + ")");
                }
            });
            for (Bitmap still : stills) await(still::isRecycled);
        } finally {
            links(LINKS);
            onMain(() -> {
                stacks().remove(host.stack);
                for (int id : new int[] {HERO_WEB, HERO_COMPONENT, HERO_HOLDER, HERO_NESTED}) {
                    host.mounter.views.remove(id);
                }
                if (web.getParent() != null) pageRoot.removeView(web);
                web.destroy();
                for (ComponentBox box : boxes) {
                    if (box == null) continue;
                    if (box.getParent() instanceof android.view.ViewGroup) {
                        ((android.view.ViewGroup) box.getParent()).removeView(box);
                    }
                    box.destroy();
                }
                if (holder[0] != null && holder[0].getParent() != null) pageRoot.removeView(holder[0]);
                host.mounter.views.put(PAGE, host.screens[PAGE]);
            });
        }
        nothingSent("a page the app took out during the gesture");
    }

    /** A box holding a component whose view is a cyan fill, framed in {@code parent} (main thread). */
    private ComponentBox cyanComponent(Box parent, int id, int x, int y, int w, int h, int[] destroyed, int at) {
        View cyan = new View(host);
        cyan.setBackgroundColor(0xff00ffff);
        ComponentBox box = new ComponentBox(host, host.mounter, id);
        host.mounter.views.put(id, box);
        HostActivity.frame(box, x, y, w, h);
        parent.addView(box);
        box.attach(counted(cyan, destroyed, at));
        return box;
    }

    private static boolean isCyan(int c) {
        return Color.red(c) < 60 && Color.green(c) > 200 && Color.blue(c) > 200;
    }

    /** A texture view filled blue once it has a surface ({@link #blue}), noting the size of each read-back. */
    private android.view.TextureView readCounted(List<int[]> readBacks, CountDownLatch drawn) {
        android.view.TextureView texture = new android.view.TextureView(host) {
            @Override public Bitmap getBitmap(int width, int height) {
                readBacks.add(new int[] {width, height});
                return super.getBitmap(width, height);
            }
        };
        texture.setSurfaceTextureListener(blue(drawn));
        return texture;
    }

    /**
     * The app deletes, in the page the finger drags back, a page-sized component showing nine texture views (a wall
     * of video previews) and a small one showing one. Each texture view read back waits for the GPU, so a frame reads
     * back at most two: the page-sized one, though it shows most, has no still rather than one with places left
     * empty, and stops at once all the same; the small one has its still. Before, the frame counted the stills that
     * read texture views back, not the texture views: the page-sized one read back its nine.
     */
    private void wallInDeletedPage() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        Box pageRoot = host.screens[PAGE].root;
        int[] ids = {WALL, WALL_SMALL};
        int[] destroyed = new int[ids.length];
        ComponentBox[] boxes = new ComponentBox[ids.length];
        List<int[]> readBacks = new ArrayList<>();
        CountDownLatch drawn = new CountDownLatch(WALL_SIDE * WALL_SIDE + 1);
        onMain(() -> {
            int w = pageRoot.getWidth(), h = pageRoot.getHeight(), s = w / 6;
            FrameLayout wall = new FrameLayout(host);
            for (int i = 0; i < WALL_SIDE * WALL_SIDE; i++) {
                FrameLayout.LayoutParams at = new FrameLayout.LayoutParams(w / WALL_SIDE, h / WALL_SIDE);
                at.leftMargin = i % WALL_SIDE * w / WALL_SIDE;
                at.topMargin = i / WALL_SIDE * h / WALL_SIDE;
                wall.addView(readCounted(readBacks, drawn), at);
            }
            FrameLayout small = new FrameLayout(host);
            small.addView(readCounted(readBacks, drawn), new FrameLayout.LayoutParams(-1, -1));
            View[] views = {wall, small};
            int[][] frames = {{0, 0, w, h}, {s, s, s, s}};
            for (int i = 0; i < ids.length; i++) {
                ComponentBox box = new ComponentBox(host, host.mounter, ids[i]);
                host.mounter.views.put(ids[i], box);
                HostActivity.frame(box, frames[i][0], frames[i][1], frames[i][2], frames[i][3]);
                pageRoot.addView(box);
                box.attach(counted(views[i], destroyed, i));
                boxes[i] = box;
            }
        });
        List<Bitmap> stills = new ArrayList<>();
        try {
            require(drawn.await(10, TimeUnit.SECONDS), "the texture views draw");
            sent();
            onMain(() -> {
                stacks().add(host.stack);
                host.stack.backStarted();
                host.stack.backProgressed(0.3f);
            });
            await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
            onMain(() -> {
                host.stack.screens.remove((Integer) PAGE);
                host.stack.popped.remove((Integer) PAGE);
                host.stack.reconcile();
                try {
                    Frozen.refreshRate = 60;
                    deleteBatch(ids);
                } finally {
                    Frozen.refreshRate = 0;
                }
                require(readBacks.size() <= 2, "the frame reads back at most two texture views (" + readBacks.size()
                        + ")");
                for (int i = 0; i < ids.length; i++) {
                    require(destroyed[i] == 1, "component " + i + " hears at once that its element is gone ("
                            + destroyed[i] + ")");
                }
                require(boxes[0].getChildCount() == 0, "the page-sized component with nine texture views has no still ("
                        + boxes[0].getChildAt(0) + ")");
                View shown = boxes[1].getChildAt(0);
                require(shown instanceof Frozen, "the small component has a still (" + shown + ")");
                stills.add(((Frozen) shown).still());
                require(readBacks.size() == 1, "its texture view alone is read back (" + readBacks.size() + ")");
            });
            onMain(() -> require(host.stack.backInvoked(), "letting go ends the app's pop"));
            settled(LIST);
            await(() -> host.stack.flight() == null);
            onMain(() -> {
                for (int i = 0; i < ids.length; i++) {
                    require(boxes[i].getParent() == null, "box " + i + " is let go once its page left");
                    require(destroyed[i] == 1, "component " + i + " is told once (" + destroyed[i] + ")");
                }
            });
            for (Bitmap still : stills) await(still::isRecycled);
        } finally {
            onMain(() -> {
                stacks().remove(host.stack);
                for (int i = 0; i < ids.length; i++) {
                    host.mounter.views.remove(ids[i]);
                    if (boxes[i] == null) continue;
                    if (boxes[i].getParent() != null) pageRoot.removeView(boxes[i]);
                    boxes[i].destroy();
                }
                host.mounter.views.put(PAGE, host.screens[PAGE]);
            });
        }
        nothingSent("a page the app took out during the gesture");
    }

    /**
     * The app deletes, in the page the finger drags back, a page-sized web view it shows fully transparent (a player
     * kept for its sound) and a component a sixth of the page wide. The web view shows nothing: it has no still and
     * stops at once, leaving the frame's web view and pixels to what shows, and the component has its still. Before,
     * the web view, showing most by its bounds, came first and took the frame's budget.
     */
    private void transparentInDeletedPage() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        Box pageRoot = host.screens[PAGE].root;
        int[] destroyed = new int[1];
        ComponentBox[] box = {null};
        AtomicReference<WebBox> made = new AtomicReference<>();
        onMain(() -> {
            int w = pageRoot.getWidth(), h = pageRoot.getHeight();
            WebBox web = (WebBox) WebBox.make(host, host.mounter, CLEAR_WEB);
            host.mounter.views.put(CLEAR_WEB, web);
            HostActivity.frame(web, 0, 0, w, h);
            pageRoot.addView(web);
            web.configure(new Object[] {2, "<body style='background: #00a000'></body>", "https://nsh.test/"}, null,
                    null, null, true, false, false, false, null, null, false);
            // Its element's `opacity: 0`.
            web.setAlpha(0);
            made.set(web);
            box[0] = redComponent(pageRoot, CLEAR_SHOWN, w / 6, h / 6, w / 6, w / 6, destroyed, 0);
        });
        WebBox web = made.get();
        List<Bitmap> stills = new ArrayList<>();
        try {
            await(() -> web.stillOf() != null && web.stillOf().getWidth() > 0 && box[0].getChildAt(0).getWidth() > 0);
            sent();
            onMain(() -> {
                stacks().add(host.stack);
                host.stack.backStarted();
                host.stack.backProgressed(0.3f);
            });
            await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
            onMain(() -> {
                host.stack.screens.remove((Integer) PAGE);
                host.stack.popped.remove((Integer) PAGE);
                host.stack.reconcile();
                try {
                    Frozen.refreshRate = 60;
                    deleteBatch(CLEAR_WEB, CLEAR_SHOWN);
                    require(host.mounter.stills(pageRoot).web == 0, "the transparent web view takes no web view's"
                            + " still of the frame");
                } finally {
                    Frozen.refreshRate = 0;
                }
                require(web.getChildCount() == 0 && web.stillOf() == null, "the transparent web view stops and"
                        + " goes, with no still (" + web.getChildAt(0) + ")");
                require(destroyed[0] == 1, "the component hears at once that its element is gone (" + destroyed[0]
                        + ")");
                View shown = box[0].getChildAt(0);
                require(shown instanceof Frozen, "the component that shows has a still (" + shown + ")");
                stills.add(((Frozen) shown).still());
            });
            onMain(() -> require(host.stack.backInvoked(), "letting go ends the app's pop"));
            settled(LIST);
            await(() -> host.stack.flight() == null);
            onMain(() -> {
                require(web.getParent() == null, "the web view's box is let go once its page left");
                require(box[0].getParent() == null, "the component's box is let go once its page left");
                require(destroyed[0] == 1, "the component is told once (" + destroyed[0] + ")");
            });
            for (Bitmap still : stills) await(still::isRecycled);
        } finally {
            onMain(() -> {
                stacks().remove(host.stack);
                host.mounter.views.remove(CLEAR_WEB);
                host.mounter.views.remove(CLEAR_SHOWN);
                if (web.getParent() != null) pageRoot.removeView(web);
                web.destroy();
                if (box[0] != null) {
                    if (box[0].getParent() != null) pageRoot.removeView(box[0]);
                    box[0].destroy();
                }
                host.mounter.views.put(PAGE, host.screens[PAGE]);
            });
        }
        nothingSent("a page the app took out during the gesture");
    }

    /**
     * The app took the page the finger drags back out; then, in one batch, it deletes a component in that page and
     * pushes another page. The push ends the gesture: the dragged page leaves at once, the views deleted in it with
     * it. The component is told once and taken down, and no still of it is drawn: a batch draws its stills once its
     * stacks changed. Before, it drew them first, for a page about to go.
     */
    private void takenDownWithItsBatch() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        Box pageRoot = host.screens[PAGE].root;
        int[] destroyed = new int[1], drawnInStill = new int[1];
        ComponentBox[] box = {null};
        onMain(() -> {
            // Counts what it draws on a software canvas, which a still is drawn on.
            View counting = new View(host) {
                @Override public void draw(android.graphics.Canvas canvas) {
                    if (!canvas.isHardwareAccelerated()) drawnInStill[0]++;
                    super.draw(canvas);
                }
            };
            counting.setBackgroundColor(0xffff0000);
            int w = pageRoot.getWidth();
            ComponentBox b = new ComponentBox(host, host.mounter, DROPPED);
            host.mounter.views.put(DROPPED, b);
            HostActivity.frame(b, w / 4, w / 4, w / 2, w / 2);
            pageRoot.addView(b);
            b.attach(counted(counting, destroyed, 0));
            box[0] = b;
        });
        try {
            await(() -> box[0].getChildAt(0).getWidth() > 0);
            sent();
            onMain(() -> {
                stacks().add(host.stack);
                host.stack.backStarted();
                host.stack.backProgressed(0.3f);
            });
            await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
            onMain(() -> {
                setRoutes(LIST);
                require(host.stack.indexOfChild(host.screens[PAGE]) >= 0, "the page the app took out still shows");
                // `DELETE` of the component, then `INSERT` of a page into the stack (`encode.rs`).
                java.nio.ByteBuffer words = java.nio.ByteBuffer.allocate(24).order(java.nio.ByteOrder.LITTLE_ENDIAN);
                words.putInt(3).putInt(DROPPED);
                words.putInt(1).putInt(STACK).putInt(DETAIL).putInt(-1);
                host.mounter.apply(words.array(), new Object[0], 0);
                require(host.stack.indexOfChild(host.screens[PAGE]) < 0, "the dragged page leaves with the push");
                require(box[0].getParent() == null, "the deleted component goes with it");
                require(destroyed[0] == 1, "the component is told once (" + destroyed[0] + ")");
                require(drawnInStill[0] == 0, "no still of it is drawn (" + drawnInStill[0] + ")");
                require(host.stack.backInvoked(), "letting go pops nothing more");
            });
            settled(DETAIL);
        } finally {
            onMain(() -> {
                stacks().remove(host.stack);
                // The page the batch inserted: the next scenario sets the routes itself.
                hosts().delete(DETAIL);
                host.mounter.views.remove(DROPPED);
                if (box[0] != null) {
                    if (box[0].getParent() != null) pageRoot.removeView(box[0]);
                    box[0].destroy();
                }
            });
        }
        nothingSent("the app's changes during the gesture");
    }

    /**
     * The app deletes native components no part of which shows in the page the finger drags back: one below the
     * window, one outside the box with `overflow: hidden` holding it, one in the first row of a list scrolled past
     * it. None has a still (before, each was drawn whole), and each is told at once. One half out of the window has a
     * still of the half that shows, where it showed.
     */
    private void unseenInDeletedPage() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        Box pageRoot = host.screens[PAGE].root;
        int[] ids = {OUT_OF_WINDOW, CLIPPED, SCROLLED, HALF_SHOWN};
        int[] destroyed = new int[ids.length];
        ComponentBox[] boxes = new ComponentBox[ids.length];
        Box[] clipper = {null};
        ScrollBox[] scroller = {null};
        // The side of each, and where the one half out of the window lies, low on the page, under no hero in flight.
        int[] side = {0, 0};
        onMain(() -> {
            int w = pageRoot.getWidth(), h = pageRoot.getHeight(), s = w / 4;
            side[0] = s;
            side[1] = h * 85 / 100 - s / 2;
            boxes[0] = redComponent(pageRoot, OUT_OF_WINDOW, 0, h * 2 + 100, s, s, destroyed, 0);
            Box clip = new Box(host, host.mounter, CLIPPER);
            host.mounter.views.put(CLIPPER, clip);
            HostActivity.frame(clip, 0, 0, s, s);
            clip.clip = true;
            pageRoot.addView(clip);
            clipper[0] = clip;
            boxes[1] = redComponent(clip, CLIPPED, s + 10, 0, s, s, destroyed, 1);
            ScrollBox scroll = new ScrollBox(host, host.mounter, SCROLLER);
            host.mounter.views.put(SCROLLER, scroll);
            HostActivity.frame(scroll, s * 2, 0, s, s);
            pageRoot.addView(scroll);
            boxes[2] = redComponent(scroll.content, SCROLLED, 0, 0, s, s, destroyed, 2);
            scroll.setContentSize(s, s * 4);
            scroll.scrollToPx(0, s * 2, false);
            scroller[0] = scroll;
            boxes[3] = redComponent(pageRoot, HALF_SHOWN, -s / 2, side[1], s, s, destroyed, 3);
        });
        Bitmap[] still = {null};
        try {
            await(() -> {
                for (ComponentBox box : boxes) if (box.getChildAt(0).getWidth() <= 0) return false;
                return true;
            });
            onMain(() -> {
                int[] at = new int[2];
                pageRoot.getLocationInWindow(at);
                require(at[0] == 0, "the page lies at the window's left edge (" + at[0] + ")");
            });
            sent();
            onMain(() -> {
                stacks().add(host.stack);
                host.stack.backStarted();
                host.stack.backProgressed(0.3f);
            });
            await(() -> host.stack.flight() != null && host.stack.flight().flying() > 0);
            onMain(() -> {
                host.stack.screens.remove((Integer) PAGE);
                host.stack.popped.remove((Integer) PAGE);
                host.stack.reconcile();
                deleteBatch(ids);
                String[] where = {"below the window", "outside the box clipping it", "scrolled away"};
                for (int i = 0; i < ids.length; i++) {
                    require(destroyed[i] == 1, "the component " + (i < 3 ? where[i] : "half out of the window")
                            + " hears at once that its element is gone (" + destroyed[i] + ")");
                }
                for (int i = 0; i < 3; i++) {
                    require(boxes[i].getChildCount() == 0, "the component " + where[i] + " has no still ("
                            + boxes[i].getChildAt(0) + ")");
                }
                View shown = boxes[3].getChildAt(0);
                require(shown instanceof Frozen, "the component half out of the window has a still (" + shown + ")");
                int s = side[0];
                android.graphics.Rect area = ((Frozen) shown).area();
                require(area.equals(new android.graphics.Rect(s - s / 2, 0, s, s)),
                        "its still holds the half that shows (" + area + " of " + s + "x" + s + ")");
                still[0] = ((Frozen) shown).still();
                require(still[0].getWidth() == area.width() && still[0].getHeight() == area.height(),
                        "drawn at its size (" + still[0].getWidth() + "x" + still[0].getHeight() + ")");
            });
            Bitmap shot = shot("component-half-shown");
            onMain(() -> {
                float x = side[0] / 4f, y = side[1] + side[0] / 2f;
                HeroFlight flight = host.stack.flight();
                for (int i = 0; flight != null && i < flight.flying(); i++) {
                    require(!flight.bounds(i).contains(x, y), "no hero covers the sample");
                }
                int shown = pixel(shot, origin(), x, y);
                require(Color.red(shown) - Color.blue(shown) > 60, "the still shows where the half showed ("
                        + hex(shown) + ")");
            });
            onMain(() -> require(host.stack.backInvoked(), "letting go ends the app's pop"));
            settled(LIST);
            await(() -> host.stack.flight() == null);
            onMain(() -> {
                for (int i = 0; i < ids.length; i++) {
                    require(boxes[i].getParent() == null, "box " + i + " is let go once its page left");
                    require(destroyed[i] == 1, "component " + i + " is told once (" + destroyed[i] + ")");
                }
            });
            await(still[0]::isRecycled);
        } finally {
            onMain(() -> {
                stacks().remove(host.stack);
                for (int i = 0; i < ids.length; i++) {
                    host.mounter.views.remove(ids[i]);
                    if (boxes[i] == null) continue;
                    if (boxes[i].getParent() instanceof android.view.ViewGroup) {
                        ((android.view.ViewGroup) boxes[i].getParent()).removeView(boxes[i]);
                    }
                    boxes[i].destroy();
                }
                for (View v : new View[] {clipper[0], scroller[0]}) if (v != null) pageRoot.removeView(v);
                host.mounter.views.remove(CLIPPER);
                host.mounter.views.remove(SCROLLER);
                host.mounter.views.put(PAGE, host.screens[PAGE]);
            });
        }
        nothingSent("a page the app took out during the gesture");
    }

    /**
     * A stack nested in a page flies the heroes of its own pop, the app takes that pop's page out and deletes a hero
     * in it, and the outer page leaves while that flight still runs: out of the window, the inner stack ends its own
     * pop and flight at once and takes down the hero it kept (before this case, no test had the inner stack fly).
     */
    private void innerFlightInDeletedPage() throws Exception {
        routes(LIST, PAGE);
        settled(PAGE);
        Box pageRoot = host.screens[PAGE].root;
        StackBox inner = new StackBox(host, host.mounter, INNER_STACK);
        StackBox.ScreenBox lower = new StackBox.ScreenBox(host, host.mounter, INNER_LOWER);
        StackBox.ScreenBox upper = new StackBox.ScreenBox(host, host.mounter, INNER_UPPER);
        onMain(() -> {
            int w = pageRoot.getWidth() / 2, h = pageRoot.getHeight() / 2;
            host.mounter.views.put(INNER_STACK, inner);
            host.mounter.views.put(INNER_LOWER, lower);
            host.mounter.views.put(INNER_UPPER, upper);
            HostActivity.frame(inner, 0, h, w, h);
            HostActivity.frame(lower.root, 0, 0, w, h);
            HostActivity.frame(upper.root, 0, 0, w, h);
            host.box(lower.root, INNER_SOURCE, w / 10, h / 10, w / 4, w / 4, GREEN, 0);
            host.box(upper.root, INNER_HERO, w / 4, h / 3, w / 2, w / 3, PURPLE, 0);
            upper.animation = 1;
            upper.heroLinks = new int[] {INNER_HERO, INNER_SOURCE, 0, 0, 0};
            pageRoot.addView(inner);
            inner.screens.add(INNER_LOWER);
            inner.screens.add(INNER_UPPER);
            inner.reconcile();
        });
        View hero = host.views[INNER_HERO];
        await(() -> inner.top() == upper && hero.isLaidOut() && hero.getWidth() > 0);
        sent();
        android.animation.Animator[] outer = new android.animation.Animator[1];
        onMain(() -> {
            stacks().add(host.stack);
            stacks().add(inner);
            host.stack.pop();
            outer[0] = stackTransition();
            inner.pop();
        });
        try {
            await(() -> inner.flight() != null && inner.flight().flying() > 0
                    && host.stack.flight() != null && host.stack.flight().flying() > 0);
            onMain(() -> {
                // The app takes the inner pop's page out and deletes its hero, kept while the inner flight runs.
                inner.screens.remove((Integer) INNER_UPPER);
                inner.popped.remove((Integer) INNER_UPPER);
                inner.reconcile();
                deleteBatch(INNER_HERO);
                require(inner.flight() != null && hero.getParent() != null, "the inner flight goes on with the hero");
                // The outer pop lands: its page, and the inner stack with it, leave the window.
                require(outer[0].isRunning(), "the outer pop still runs");
                outer[0].end();
                require(!inner.isAttachedToWindow(), "the inner stack is out of the window");
                require(inner.flight() == null, "the inner flight ends as it leaves the window");
                require(inner.indexOfChild(upper) < 0, "the inner pop ends with it");
                require(hero.getParent() == null, "the hero it kept is taken down");
            });
            settled(LIST);
            await(() -> host.stack.flight() == null);
        } finally {
            onMain(() -> {
                stacks().remove(host.stack);
                stacks().remove(inner);
                for (int id : new int[] {INNER_STACK, INNER_LOWER, INNER_UPPER, INNER_SOURCE, INNER_HERO}) {
                    host.mounter.views.remove(id);
                }
                if (inner.getParent() != null) pageRoot.removeView(inner);
            });
        }
        // The inner page the app took out hears nothing; the outer page's flight ends as usual.
        returnedThenDismissed(PAGE);
    }

    /** Writes ten seconds of a quiet 440 Hz tone, as a WAV file, to {@code file}. */
    private static File tone(File file) throws java.io.IOException {
        int rate = 8000, samples = rate * 10;
        java.nio.ByteBuffer b = java.nio.ByteBuffer.allocate(44 + samples * 2).order(java.nio.ByteOrder.LITTLE_ENDIAN);
        b.put("RIFF".getBytes()).putInt(36 + samples * 2).put("WAVE".getBytes());
        b.put("fmt ".getBytes()).putInt(16).putShort((short) 1).putShort((short) 1).putInt(rate).putInt(rate * 2)
                .putShort((short) 2).putShort((short) 16);
        b.put("data".getBytes()).putInt(samples * 2);
        for (int i = 0; i < samples; i++) b.putShort((short) (2000 * Math.sin(2 * Math.PI * 440 * i / rate)));
        try (FileOutputStream out = new FileOutputStream(file)) {
            out.write(b.array());
        }
        return file;
    }

    /** Where a view lies in its parent, to put it back after the app deleted it. */
    private static final class Placed {
        final android.view.ViewGroup parent;
        final int index;

        Placed(View view) {
            parent = (android.view.ViewGroup) view.getParent();
            index = parent.indexOfChild(view);
        }

        /** Back as the next scenario expects it. */
        void restore(HostActivity host, int id) {
            View view = host.views[id];
            host.mounter.views.put(id, view);
            if (view.getParent() == null) parent.addView(view, index);
        }
    }

    // --- Helpers ----------------------------------------------------------------

    /** What went to the engine since the last call: hero signals and dismissals, in order. */
    private List<String> sent() {
        List<String> out = new ArrayList<>();
        onMain(() -> {
            out.addAll(host.sent);
            host.sent.clear();
        });
        return out;
    }

    private void nothingSent(String what) {
        List<String> sent = sent();
        require(sent.isEmpty(), what + " sends no signal and no dismissal (" + sent + ")");
    }

    /** The core heard the heroes are back, then the page's dismissal, once each. */
    private void returnedThenDismissed(int page) {
        List<String> sent = sent();
        require(sent.equals(List.of(returned(page), dismissed(page))),
                "the signal, then the dismissal, once each (" + sent + ")");
    }

    private static String returned(int page) {
        return "heroesReturned " + page;
    }

    private static String dismissed(int page) {
        return "event " + page + " " + Native.DISMISS;
    }

    /** Gives the page these hero links (hero, source, bounds, the hero's and the source's resize). */
    private void links(int[] links) {
        onMain(() -> host.screens[PAGE].heroLinks = links);
    }

    /** Which events the app listens to, by node id (1: the app, as for its `BackHandler`). */
    private android.util.SparseLongArray appEvents() {
        try {
            java.lang.reflect.Field field = Mounter.class.getDeclaredField("events");
            field.setAccessible(true);
            return (android.util.SparseLongArray) field.get(host.mounter);
        } catch (ReflectiveOperationException error) {
            throw new AssertionError(error);
        }
    }

    /**
     * Deletes {@code ids} in one mount batch, as the core sends it (main thread). Scenarios delete through it rather
     * than {@link Mounter#delete}: the batch's end does part of the work, such as stopping the web views and
     * components deleted in a page that still shows leaving.
     */
    private void deleteBatch(int... ids) {
        java.nio.ByteBuffer words = java.nio.ByteBuffer.allocate(8 * ids.length)
                .order(java.nio.ByteOrder.LITTLE_ENDIAN);
        // `DELETE` (`encode.rs`).
        for (int id : ids) words.putInt(3).putInt(id);
        host.mounter.apply(words.array(), new Object[0], 0);
    }

    /** Waits for the next frame: what the main thread does then is in another frame than before. */
    private void nextFrame() throws Exception {
        CountDownLatch frame = new CountDownLatch(1);
        onMain(() -> android.view.Choreographer.getInstance().postFrameCallback(time -> frame.countDown()));
        require(frame.await(5, TimeUnit.SECONDS), "a frame comes");
    }

    /** The node hosting each screen, header item or modal, by id (the mounter's). */
    private android.util.SparseIntArray hosts() {
        try {
            java.lang.reflect.Field field = Mounter.class.getDeclaredField("hosts");
            field.setAccessible(true);
            return (android.util.SparseIntArray) field.get(host.mounter);
        } catch (ReflectiveOperationException error) {
            throw new AssertionError(error);
        }
    }

    /** The mounter's stacks: the back button and gesture go to them. */
    @SuppressWarnings("unchecked")
    private List<StackBox> stacks() {
        try {
            java.lang.reflect.Field field = Mounter.class.getDeclaredField("stacks");
            field.setAccessible(true);
            return (List<StackBox>) field.get(host.mounter);
        } catch (ReflectiveOperationException error) {
            throw new AssertionError(error);
        }
    }

    private static float mid(float a, float b) {
        return (a + b) / 2;
    }

    private static boolean near(float a, float b) {
        return Math.abs(a - b) <= 2;
    }

    /** Blue shows there, even at half alpha over white (the page background is white, the yellow red-heavy). */
    private static boolean isBlue(int c) {
        return Color.blue(c) - Color.red(c) > 60;
    }

    private static boolean isGreen(int c) {
        return Color.green(c) - Color.red(c) > 60 && Color.green(c) - Color.blue(c) > 60;
    }

    private static boolean isYellow(int c) {
        return Color.red(c) > 200 && Color.green(c) > 180 && Color.blue(c) < 120;
    }

    private static boolean isPurple(int c) {
        return Color.red(c) - Color.green(c) > 60 && Color.blue(c) - Color.green(c) > 60;
    }

    private static String hex(int c) {
        return String.format("#%08x", c);
    }

    /** Where the stack is in the window. */
    private int[] origin() {
        int[] at = new int[2];
        host.stack.getLocationInWindow(at);
        return at;
    }

    private static int pixel(Bitmap shot, int[] origin, float x, float y) {
        int px = Math.max(0, Math.min(shot.getWidth() - 1, Math.round(origin[0] + x)));
        int py = Math.max(0, Math.min(shot.getHeight() - 1, Math.round(origin[1] + y)));
        return shot.getPixel(px, py);
    }

    /** The window as the display shows it, once the frames already asked for are drawn; kept as `name`.png. */
    private Bitmap shot(String name) throws Exception {
        Thread.sleep(200);
        waitForIdleSync();
        AtomicReference<Bitmap> bitmap = new AtomicReference<>();
        int[] result = {-1};
        CountDownLatch done = new CountDownLatch(1);
        onMain(() -> {
            View decor = host.getWindow().getDecorView();
            Bitmap b = Bitmap.createBitmap(decor.getWidth(), decor.getHeight(), Bitmap.Config.ARGB_8888);
            bitmap.set(b);
            PixelCopy.request(host.getWindow(), b, r -> {
                result[0] = r;
                done.countDown();
            }, new Handler(copies.getLooper()));
        });
        require(done.await(5, TimeUnit.SECONDS) && result[0] == PixelCopy.SUCCESS, "the window could be copied (" + result[0] + ")");
        if (frames != null) {
            try (FileOutputStream out = new FileOutputStream(new File(frames, name + ".png"))) {
                bitmap.get().compress(Bitmap.CompressFormat.PNG, 100, out);
            }
        }
        return bitmap.get();
    }

    private void routes(Integer... screens) {
        onMain(() -> setRoutes(screens));
    }

    private void setRoutes(Integer... screens) {
        host.stack.screens.clear();
        host.stack.screens.addAll(Arrays.asList(screens));
        host.stack.popped.clear();
        host.stack.reconcile();
    }

    private void settled(int top) throws Exception {
        await(() -> {
            int n = host.stack.getChildCount();
            return n == host.stack.screens.size() - host.stack.popped.size() && n > 0
                    && host.stack.getChildAt(n - 1) == host.screens[top]
                    && host.screens[top].getVisibility() == View.VISIBLE
                    && host.screens[top].getTranslationX() == 0
                    && host.screens[top].getAlpha() == 1
                    // Its last frames can place the page before it ends: a gesture starts only once it did.
                    && stackTransition() == null;
        });
    }

    /** The stack's push or pop still running, if any. */
    private android.animation.Animator stackTransition() {
        try {
            java.lang.reflect.Field field = StackBox.class.getDeclaredField("transition");
            field.setAccessible(true);
            return (android.animation.Animator) field.get(host.stack);
        } catch (ReflectiveOperationException error) {
            throw new AssertionError(error);
        }
    }

    private void await(BooleanSupplier condition) throws Exception {
        long deadline = SystemClock.uptimeMillis() + 10000;
        AtomicBoolean done = new AtomicBoolean();
        do {
            onMain(() -> done.set(condition.getAsBoolean()));
            if (done.get()) return;
            Thread.sleep(20);
        } while (SystemClock.uptimeMillis() < deadline);
        throw new AssertionError("native condition timed out");
    }

    private void onMain(Runnable action) {
        AtomicReference<Throwable> failure = new AtomicReference<>();
        runOnMainSync(() -> { try { action.run(); } catch (Throwable error) { failure.set(error); } });
        if (failure.get() != null) throw new AssertionError(failure.get());
    }

    private static void require(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    /** A stack as the core builds one: a list with three sources, a shared page with their heroes, a plain page. */
    public static final class HostActivity extends Activity {
        NshView owner;
        Mounter mounter;
        StackBox stack;
        /** The list scrolled past its first row ({@link #SOURCE_F}). */
        ScrollBox scroll;
        final StackBox.ScreenBox[] screens = new StackBox.ScreenBox[DETAIL + 1];
        final View[] views = new View[INNER_HERO + 1];
        /** What the mounter sent the engine: hero signals and dismissals ({@link Mounter#sends}). */
        final List<String> sent = new ArrayList<>();
        /** Whether the last press the view went back with was handled, or null. */
        Boolean pressed;

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            // No engine runs: the press goes on to the mounter as it does with one.
            owner = new NshView(this) {
                @Override public boolean handleBack() {
                    releaseBack();
                    pressed = mounter().handleBack();
                    return pressed;
                }
            };
            mounter = owner.mounter();
            mounter.sends = what -> {
                String[] parts = what.split(" ");
                if (parts[0].equals("heroesReturned")) {
                    sent.add(what);
                    return;
                }
                int id = Integer.parseInt(parts[1]), kind = Integer.parseInt(parts[2]);
                // A video's load, error and end: what it tells the app on its own time.
                if (kind == Native.DISMISS || (id == VIDEO
                        && (kind == Native.LOAD || kind == Native.ERROR || kind == Native.END))) {
                    sent.add(what);
                }
            };
            FrameLayout root = new FrameLayout(this);
            stack = new StackBox(this, mounter, STACK);
            mounter.views.put(STACK, stack);
            root.addView(stack, new FrameLayout.LayoutParams(-1, -1));
            for (int id = LIST; id <= DETAIL; id++) {
                screens[id] = new StackBox.ScreenBox(this, mounter, id);
                mounter.views.put(id, screens[id]);
            }
            setContentView(root);
        }

        /** Lays the pages out at the stack's size, as the core would, and links the heroes to their sources. */
        void build() {
            int w = stack.getWidth(), h = stack.getHeight();
            for (int id = LIST; id <= DETAIL; id++) frame(screens[id].root, 0, 0, w, h);
            Box list = screens[LIST].root, page = screens[PAGE].root;
            box(list, SOURCE_A, w / 10, h * 6 / 10, w * 3 / 10, w * 3 / 10, BLUE, 24);
            box(list, SOURCE_B, w * 15 / 100, h * 6 / 10 + w / 20, w / 5, w / 5, YELLOW, 12);
            box(list, SOURCE_C, w * 6 / 10, h + 100, w / 5, w / 5, MAGENTA, 0);
            box(page, HERO_A, w / 20, h * 15 / 100, w * 9 / 10, w * 6 / 10, BLUE, 0);
            box(page, HERO_B, w * 3 / 10, h * 15 / 100 + w / 10, w * 4 / 10, w * 4 / 10, YELLOW, 0);
            box(page, HERO_C, w * 6 / 10, h / 2 + w / 5, w / 5, w / 5, MAGENTA, 0);
            // A hero showing its content scrolled: its child lies in its lower half, scrolled into the upper.
            Box d = box(page, HERO_D, w * 5 / 100, h * 78 / 100, w * 4 / 10, w * 4 / 10, YELLOW, 0);
            box(d, CHILD_D, 0, w * 2 / 10, w * 4 / 10, w * 2 / 10, GREEN, 0);
            d.scrollTo(0, w * 2 / 10);
            box(list, SOURCE_D, w * 6 / 10, h * 5 / 100, w / 5, w / 5, GREEN, 0);
            // A source outside the box with `overflow: hidden` holding it.
            Box clip = box(list, CLIP_E, w * 5 / 100, h * 3 / 10, w / 5, w / 5, 0, 0);
            clip.clip = true;
            box(clip, SOURCE_E, 0, w / 4, w / 10, w / 10, ORANGE, 0);
            box(page, HERO_E, w * 5 / 100, h * 47 / 100, w / 10, w / 10, ORANGE, 0);
            // A source in the first row of a list scrolled past it.
            scroll = new ScrollBox(this, mounter, SCROLL_F);
            mounter.views.put(SCROLL_F, scroll);
            frame(scroll, w * 5 / 100, h * 42 / 100, w * 3 / 10, h * 15 / 100);
            list.addView(scroll);
            box(scroll.content, SOURCE_F, 0, 0, w / 5, w / 5, ORANGE, 0);
            scroll.setContentSize(w * 3 / 10, h * 2);
            scroll.scrollToPx(0, h, false);
            box(page, HERO_F, w * 2 / 10, h * 47 / 100, w / 10, w / 10, ORANGE, 0);
            // A hero in another, with sources apart: each flies on its own.
            Box g = box(page, HERO_G, w * 55 / 100, h * 78 / 100, w * 4 / 10, w * 4 / 10, GREEN, 0);
            box(g, HERO_H, w * 2 / 10, w * 2 / 10, w * 15 / 100, w * 15 / 100, PURPLE, 0);
            box(list, SOURCE_G, w * 55 / 100, h * 15 / 100, w * 4 / 10, w * 4 / 10, GREEN, 0);
            box(list, SOURCE_H, w * 5 / 100, h * 5 / 100, w * 15 / 100, w * 15 / 100, PURPLE, 0);
            box(screens[DETAIL].root, DETAIL_BOX, w / 10, h / 10, w / 2, w / 4, ORANGE, 0);
            screens[PAGE].animation = 1;
            // hero, source, bounds, the hero's and the source's resize (0 layout, 1 clip, 2 scale).
            screens[PAGE].heroLinks = LINKS;
        }

        private Box box(Box parent, int id, int x, int y, int w, int h, int color, float radius) {
            Box b = new Box(this, mounter, id);
            mounter.views.put(id, b);
            views[id] = b;
            b.decor.fill = color;
            Arrays.fill(b.decor.radii, radius);
            frame(b, x, y, w, h);
            parent.addView(b);
            return b;
        }

        static void frame(View v, int x, int y, int w, int h) {
            Box.Frame f = Box.frame(v);
            f.left = x;
            f.top = y;
            f.right = x + w;
            f.bottom = y + h;
            f.width = w;
            f.height = h;
            v.setLayoutParams(f);
        }

        @Override protected void onDestroy() {
            if (owner != null) owner.destroy();
            super.onDestroy();
        }
    }
}
