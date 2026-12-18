package com.longbridge.nsh;

/**
 * Coverage for {@link BoundLook}, what {@code Mounter.applyDynamic} puts over a view's style on the frames of a
 * transition or keyframes: the animator sends only the values that changed, so a bound value that holds still must
 * survive the style's frames while another bound value of the same view moves. Plain JDK:
 *
 * <pre>
 * javac -d target/java-tests crates/nsh-platform-android/java/com/longbridge/nsh/BoundLook.java \
 *   crates/nsh-platform-android/tests/java/com/longbridge/nsh/BoundLookTest.java
 * java -cp target/java-tests com.longbridge.nsh.BoundLookTest
 * </pre>
 */
public final class BoundLookTest {
    // Property codes (`animation.rs`).
    private static final int OPACITY = 0, TRANSLATE_X = 1, TRANSLATE_Y = 2, SCALE = 3, SCALE_X = 4, SCALE_Y = 5;
    private static final int ROTATE = 6, BACKGROUND = 7, PERSPECTIVE = 10, BORDER = 11, TEXT_COLOR = 12;

    public static void main(String[] args) {
        // Nothing bound: the style's values.
        BoundLook look = new BoundLook();
        check("unbound alpha is the style's", look.alpha(0.3f) == 0.3f);
        check("unbound scale is the style's", look.scaleX(2) == 2 && look.scaleY(3) == 3);
        check("unbound fill is the style's", look.fill(0xff00ff00) == 0xff00ff00);

        // The batch's outputs: every bound value. translateX moves, scaleX holds still at 0.5.
        look.put(TRANSLATE_X, 0);
        look.put(SCALE_X, 0.5f);
        look.put(SCALE_Y, 0.5f);
        look.put(OPACITY, 0.25f);
        // The frames after it send only translateX.
        for (int frame = 1; frame <= 10; frame++) {
            look.put(TRANSLATE_X, frame * 4);
            // A transition's frame on the same view (its background), from the style's identity transform and
            // full opacity: the moving value and the still ones are both the bound ones.
            check("frame " + frame + ": translateX follows the animator", look.translationX(0) == frame * 4);
            check("frame " + frame + ": still scaleX keeps its bound value", look.scaleX(1) == 0.5f);
            check("frame " + frame + ": still scaleY keeps its bound value", look.scaleY(1) == 0.5f);
            check("frame " + frame + ": still opacity keeps its bound value", look.alpha(1) == 0.25f);
            check("frame " + frame + ": unbound rotation is the style's", look.rotation(15) == 15);
        }

        // Alpha is clamped as `Mounter.animated` clamps it (a spring's overshoot).
        look.put(OPACITY, 1.2f);
        check("alpha clamps above", look.alpha(0) == 1);
        look.put(OPACITY, -0.1f);
        check("alpha clamps below", look.alpha(1) == 0);

        // A uniform scale replaces the single axes before it; a single axis after it wins on its axis.
        look.put(SCALE, 2);
        check("uniform scale sets x", look.scaleX(1) == 2 && !look.has(SCALE_X));
        check("uniform scale sets y", look.scaleY(1) == 2 && !look.has(SCALE_Y));
        look.put(SCALE_Y, 3);
        check("a later scaleY wins on y", look.scaleY(1) == 3 && look.scaleX(1) == 2);

        // Colors travel as ARGB bits in the float.
        int red = 0xffff0000, blue = 0x800000ff;
        look.put(BACKGROUND, Float.intBitsToFloat(red));
        look.put(BORDER, Float.intBitsToFloat(blue));
        check("bound fill", look.fill(0) == red);
        check("bound border color is every side's", look.border(0xff000000) == blue);
        check("text color unbound", !look.has(TEXT_COLOR));
        look.put(PERSPECTIVE, -0.002f);
        check("bound perspective", look.perspective(0) == -0.002f);
        check("unbound translateY is the style's", !look.has(TRANSLATE_Y));

        // Out of sight: the held bits are what `showHeld` still has to set; a uniform scale drops the held axes.
        BoundLook held = new BoundLook();
        held.put(SCALE_X, 2);
        held.held |= 1 << SCALE_X;
        held.put(SCALE, 3);
        held.held |= 1 << SCALE;
        check("held uniform scale replaces a held axis", held.held == 1 << SCALE);
        check("held values are the latest", held.scaleX(1) == 3);
        System.out.println("ok");
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }
}
