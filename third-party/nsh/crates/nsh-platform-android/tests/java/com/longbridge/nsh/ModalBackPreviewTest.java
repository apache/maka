package com.longbridge.nsh;

/**
 * Coverage for the modal predictive-back preview's mapping: the gesture's
 * progress eased to how far the dialog's content follows it (down, shrunk,
 * dimmed), and back to rest. Plain JDK, no Android APIs:
 *
 * <pre>
 * javac -d target/java-tests \
 *   crates/nsh-platform-android/java/com/longbridge/nsh/ModalBackPreview.java \
 *   crates/nsh-platform-android/tests/java/com/longbridge/nsh/ModalBackPreviewTest.java
 * java -cp target/java-tests com.longbridge.nsh.ModalBackPreviewTest
 * </pre>
 */
public final class ModalBackPreviewTest {
    public static void main(String[] args) {
        ModalBackPreview preview = new ModalBackPreview();
        float density = 3f;

        // At rest nothing follows.
        check("at rest", preview.atRest());
        check("no travel at rest", preview.translationY(density, false) == 0);
        check("no shrink at rest", preview.scale(false) == 1f);
        check("no dim at rest", preview.alpha() == 1f);

        // Full progress: the whole follow.
        preview.follow(1f);
        check("full progress eases to 1", preview.eased() == 1f);
        check("full travel", preview.translationY(density, false) == 58f * density);
        check("full shrink", preview.scale(false) == 0.95f);
        check("full dim", preview.alpha() == 0.9f);

        // Halfway in progress is most of the way in travel (square-root ease).
        preview.follow(0.25f);
        check("a quarter progress eases to a half", preview.eased() == 0.5f);
        check("half travel", preview.translationY(density, false) == 29f * density);
        check("half shrink", preview.scale(false) == 0.975f);
        check("half dim", preview.alpha() == 0.95f);

        // Progress is clamped to what the system reports.
        preview.follow(1.5f);
        check("over-full progress clamps to full", preview.eased() == 1f);
        preview.follow(-0.5f);
        check("negative progress clamps to rest", preview.atRest());

        // A fade presentation (a centered card) travels less and does not shrink.
        preview.follow(1f);
        check("fade travel", preview.translationY(density, true) == 58f * 0.4f * density);
        check("fade does not shrink", preview.scale(true) == 1f);
        check("fade dims as a sheet", preview.alpha() == 0.9f);

        // A settle walks the follow back to rest; reset lands there at once.
        preview.setEased(preview.eased() * 0.5f);
        check("a settle frame halves the travel",
                preview.translationY(density, false) == 29f * density);
        preview.reset();
        check("reset is at rest", preview.atRest());
        check("reset does not travel", preview.translationY(density, false) == 0);

        // Panel selection: the full-bounds backdrop behind stays fixed.
        check("no children, no panels", ModalBackPreview.panels(new boolean[] {}).length == 0);
        check("a lone full-bounds child is ambiguous",
                eq(ModalBackPreview.panels(new boolean[] {true}), new boolean[] {false}));
        check("a lone content child follows",
                eq(ModalBackPreview.panels(new boolean[] {false}), new boolean[] {true}));
        check("backdrop then panel",
                eq(ModalBackPreview.panels(new boolean[] {true, false}), new boolean[] {false, true}));
        check("backdrop then a full-bounds panel wrapper",
                eq(ModalBackPreview.panels(new boolean[] {true, true}), new boolean[] {false, true}));
        check("no backdrop: all content follows",
                eq(ModalBackPreview.panels(new boolean[] {false, false}), new boolean[] {true, true}));
        check("backdrop then two panels",
                eq(ModalBackPreview.panels(new boolean[] {true, false, false}),
                        new boolean[] {false, true, true}));

        System.out.println("ModalBackPreviewTest: ok");
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }

    private static boolean eq(boolean[] a, boolean[] b) {
        if (a.length != b.length) return false;
        for (int i = 0; i < a.length; i++) {
            if (a[i] != b[i]) return false;
        }
        return true;
    }
}
