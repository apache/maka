package com.longbridge.nsh;

import java.util.ArrayList;
import java.util.List;

/**
 * Films {@link Tween}s frame by frame at 120 Hz, as {@code Mounter} runs them in {@code ValueAnimator}s: a spring that
 * interrupts a spring goes on at the speed it had, anything else starts from rest. The checks are those of
 * {@code nsh-core}'s {@code transition/motion_tests.rs}. Plain JDK:
 *
 * <pre>
 * javac -d target/java-tests crates/nsh-platform-android/java/com/longbridge/nsh/{Tween,Spring}.java \
 *   crates/nsh-platform-android/tests/java/com/longbridge/nsh/TweenTest.java
 * java -cp target/java-tests com.longbridge.nsh.TweenTest
 * </pre>
 */
public final class TweenTest {
    private static final float FRAME = 1000f / 120;

    /** Makes the spring of one kind; a motion has one of its own. */
    private interface Springs {
        Spring make();
    }

    /** One number of a motion restarted on the way, as an animator drives it. */
    private static final class Film {
        final List<Float> values = new ArrayList<>();
        private final Springs springs;
        private Tween motion;
        private float at;
        private int frames;
        private float duration;

        Film(Springs springs, float from) {
            this.springs = springs;
            at = from;
            duration = springs.make().duration;
        }

        /** Replaces what runs, between two frames, by a motion to {@code to}. */
        void aim(float to) {
            aim(to, new Tween(null, springs.make(), new float[] {at}, new float[] {to}, null, null), false);
        }

        void aim(float to, Tween next, boolean delayed) {
            next.takeOver(motion, delayed);
            motion = next;
            frames = 0;
            // `ValueAnimator.start` updates at once.
            motion.getInterpolation(0);
            at = motion.value(0);
        }

        /** Draws {@code n} frames; the first of a motion is at its fraction 0. */
        Film run(int n) {
            for (int i = 0; i < n; i++) {
                motion.getInterpolation(Math.min(frames++ * FRAME / duration, 1));
                values.add(at = motion.value(0));
            }
            return this;
        }

        float speed(int frame) {
            return (values.get(frame) - values.get(frame - 1)) / FRAME;
        }
    }

    public static void main(String[] args) {
        Springs[] springs = {
            // The settle times are `nsh_core`'s `Spring::settle_ms`.
            () -> Spring.physical(503.5f, 44.88f, 1, 411.5f),
            () -> Spring.physical(503.5f, 26.9f, 1, 513.6f),
            () -> Spring.physical(503.5f, 80.8f, 1, 1036f),
            () -> Spring.fitted(0.7f, 400),
        };
        String[] names = {"critical", "underdamped", "overdamped", "fitted"};
        for (int i = 0; i < springs.length; i++) {
            sentBack(names[i], springs[i]);
            sameTarget(names[i], springs[i]);
            everyFrame(names[i], springs[i]);
            settles(names[i], springs[i]);
            takesThePlaceOf(names[i], springs[i]);
        }
        curves(springs[0]);
        delayed(springs[0]);
        colors(springs[0]);
        channels(springs[0]);
        twiceBeforeAFrame(springs[0]);
        atOnce();
        firstFrameAfterADelay(springs[0]);
        System.out.println("TweenTest: PASS");
    }

    /** Sent back halfway it slows down and turns: its speed never jumps. */
    private static void sentBack(String name, Springs springs) {
        Film film = new Film(springs, 0);
        film.aim(300);
        film.run(10);
        film.aim(0);
        film.run(12);
        float before = film.speed(9);
        check(name + ": moving when sent back", before > 0.5f);
        System.out.println(name + " sent back after 10 frames: " + film.values);
        check(name + ": stops dead", film.speed(10) > before * 0.15f);
        check(name + ": turns", film.speed(21) < -0.1f);
    }

    /** The same target set again changes nothing. */
    private static void sameTarget(String name, Springs springs) {
        Film once = new Film(springs, 0), twice = new Film(springs, 0);
        once.aim(300);
        once.run(30);
        twice.aim(300);
        twice.run(8);
        twice.aim(300);
        twice.run(22);
        for (int i = 0; i < 30; i++) {
            float off = Math.abs(once.values.get(i) - twice.values.get(i));
            check(name + ": aimed again it is off by " + off + " on frame " + i, off < 0.05f);
        }
    }

    /** Aimed again on every frame (a target that follows something) it moves all the same. */
    private static void everyFrame(String name, Springs springs) {
        Film once = new Film(springs, 0), always = new Film(springs, 0);
        once.aim(300);
        once.run(20);
        always.aim(300);
        always.run(2);
        for (int i = 2; i < 20; i++) {
            always.aim(300);
            always.run(1);
        }
        float off = Math.abs(once.values.get(19) - always.values.get(19));
        check(name + ": aimed on every frame it is off by " + off, off < 0.5f);
    }

    /** It ends on its target, without a jump. */
    private static void settles(String name, Springs springs) {
        Film film = new Film(springs, 0);
        film.aim(300);
        film.run(8);
        film.aim(40);
        film.run(240);
        int last = film.values.size() - 1;
        check(name + ": ends at " + film.values.get(last), film.values.get(last) == 40);
        for (int i = last - 230; i <= last; i++) {
            if (film.values.get(i) == 40 && film.values.get(i - 1) != 40) {
                float jump = Math.abs(film.values.get(i - 1) - 40);
                check(name + ": lands with a jump of " + jump, jump < 1.5f);
            }
        }
    }

    /**
     * A view that takes the place of one on its way (`MountItem::FrameFrom`), 400 to its left and at twice its size, goes
     * on as that one would have; so does one in its content, which only the width moves.
     */
    private static void takesThePlaceOf(String name, Springs springs) {
        float[] from = {0, 10, 100, 30}, to = {300, 10, 600, 50};
        Tween old = new Tween(null, springs.make(), from, to, null, null);
        Tween same = new Tween(null, springs.make(), from, to, null, null);
        float duration = springs.make().duration;
        for (int i = 0; i < 9; i++) {
            old.getInterpolation(i * FRAME / duration);
            same.getInterpolation(i * FRAME / duration);
        }
        float[] twice = {2, 2, 2, 2}, byWidth = {1, 0, 0.5f, 0};
        float[] shown = new float[4], now = new float[4];
        for (int i = 0; i < 4; i++) {
            shown[i] = old.value(i) - to[i];
            now[i] = old.value(i);
        }
        float[] big = Tween.carry(shown, 0, twice), in = Tween.carry(shown, 1, byWidth);
        float width = shown[2] - shown[0];
        check(name + ": twice as far", big[0] == 2 * shown[0] && Math.abs(big[2] - big[0] - 2 * width) < 0.01f);
        check(name + ": by its width", in[0] == width && in[1] == 0 && Math.abs(in[2] - 1.5f * width) < 0.01f && in[3] == 0);
        // Where they start, then back to where the old one came from.
        Tween back = new Tween(null, springs.make(), now, from, null, null);
        back.takeOver(same, false);
        Tween next = moved(springs, big, new float[] {-600, 0, -1000, -40});
        next.takeOver(old.carried(0, twice), false);
        Tween inside = moved(springs, in, new float[] {-200, 0, -300, 0});
        inside.takeOver(old.carried(1, byWidth), false);
        for (int i = 0; i < 20; i++) {
            for (Tween t : new Tween[] {back, next, inside}) t.getInterpolation(i * FRAME / duration);
            float x = back.value(0) - to[0], w = back.value(2) - back.value(0) - 300;
            check(name + ": goes on twice as fast on frame " + i, Math.abs(next.value(0) - 2 * x) < 0.05f);
            check(name + ": goes on by the width on frame " + i, Math.abs(inside.value(0) - w) < 0.05f);
        }
    }

    private static Tween moved(Springs springs, float[] from, float[] to) {
        return new Tween(null, springs.make(), from, to, null, null);
    }

    /** A curve has no speed to start with, and gives none on. */
    private static void curves(Springs springs) {
        Film film = new Film(springs, 0);
        film.aim(300);
        film.run(8);
        float at = film.values.get(7);
        film.duration = 300;
        Tween curve = new Tween(t -> t, null, new float[] {at}, new float[] {0}, null, null);
        film.aim(0, curve, false);
        film.run(3);
        check("a curve starts where the view is", film.values.get(8) == at);
        check("a curve keeps its shape", Math.abs(film.values.get(10) - at * (1 - 2 * FRAME / 300)) < 0.01f);
        film.duration = springs.make().duration;
        film.aim(300);
        film.run(1);
        check("a spring after a curve starts from rest", film.values.get(11).equals(film.values.get(10)));
    }

    /** After a delay the values have stood still. */
    private static void delayed(Springs springs) {
        Film film = new Film(springs, 0);
        film.aim(300);
        film.run(8);
        float at = film.values.get(7);
        film.aim(0, new Tween(null, springs.make(), new float[] {at}, new float[] {0}, null, null), true);
        film.run(1);
        check("a delayed spring starts from rest", film.values.get(8) == at);
    }

    /** Colors go on at their speed too, and never leave their range. */
    private static void colors(Springs springs) {
        int black = 0xff000000, white = 0xffffffff, clear = 0x00ffffff;
        Tween there = new Tween(null, springs.make(), null, null, new int[] {black, clear}, new int[] {white, white});
        for (int i = 0; i < 8; i++) there.getInterpolation(i * FRAME / springs.make().duration);
        int gray = there.color(0), veil = there.color(1);
        check("halfway", (gray & 0xff) > 40 && (gray & 0xff) < 200 && (veil >>> 24) > 40 && (veil & 0xffffff) == 0xffffff);
        Tween back = new Tween(null, springs.make(), null, null, new int[] {gray, veil}, new int[] {black, clear});
        back.takeOver(there, false);
        for (int i = 0; i < 2; i++) back.getInterpolation(0);
        check("goes on brightening", (back.color(0) & 0xff) > (gray & 0xff) && (back.color(1) >>> 24) > (veil >>> 24));
        for (int i = 0; i < 200; i++) {
            back.getInterpolation(Math.min(i * FRAME / springs.make().duration, 1));
            check("opaque stays opaque", back.color(0) >>> 24 == 0xff);
        }
        check("ends on its color", back.color(0) == black && back.color(1) >>> 24 == 0);
        Tween still = new Tween(null, springs.make(), null, null, new int[] {gray}, new int[] {gray});
        still.takeOver(there, false);
        for (int i = 0; i < 2; i++) still.getInterpolation(0.1f);
        check("a color where it goes stays", still.color(0) == gray);
    }

    /** Each number has a speed of its own; one that is where it goes stays there. */
    private static void channels(Springs springs) {
        Tween there = new Tween(null, springs.make(), new float[] {0, 0, 5}, new float[] {300, -100, 5}, null, null);
        for (int i = 0; i < 8; i++) there.getInterpolation(i * FRAME / springs.make().duration);
        float x = there.value(0), y = there.value(1);
        Tween back = new Tween(null, springs.make(), new float[] {x, y, 5}, new float[] {0, y, 80}, null, null);
        back.takeOver(there, false);
        for (int i = 0; i < 2; i++) back.getInterpolation(0);
        check("x goes on", back.value(0) > x + 1);
        check("y is where it goes", back.value(1) == y);
        check("z starts from rest", back.value(2) - 5 < 5);
    }

    /** Replaced again before it drew a frame, the speed is not lost. */
    private static void twiceBeforeAFrame(Springs springs) {
        Film once = new Film(springs, 0), twice = new Film(springs, 0);
        for (Film film : new Film[] {once, twice}) {
            film.aim(300);
            film.run(8);
            if (film == twice) film.aim(200);
            film.aim(0);
            film.run(4);
        }
        check("replaced twice " + once.values + " " + twice.values, Math.abs(once.values.get(11) - twice.values.get(11)) < 0.5f);
    }

    /** A spring given no time is there at once. */
    private static void atOnce() {
        for (Spring spring : new Spring[] {Spring.fitted(0.7f, 0), Spring.physical(0, 0, 0, 0)}) {
            Tween tween = new Tween(null, spring, new float[] {5}, new float[] {80}, null, null);
            check("no time: at " + tween.getInterpolation(1), tween.getInterpolation(1) == 1 && tween.value(0) == 80);
        }
    }

    /** `ValueAnimator` asks for no start before a delay: the first frame after it is some way in already. */
    private static void firstFrameAfterADelay(Springs springs) {
        Tween tween = new Tween(null, springs.make(), new float[] {0}, new float[] {300}, null, null);
        tween.getInterpolation(0.05f);
        check("the first frame after a delay is at " + tween.value(0), tween.value(0) > 5);
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }
}
