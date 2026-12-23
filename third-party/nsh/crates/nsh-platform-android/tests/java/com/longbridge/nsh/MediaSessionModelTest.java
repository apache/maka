package com.longbridge.nsh;

import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.Arrays;

/**
 * Coverage for {@link MediaSessionModel}: {@code encode.rs} command decoding, active/notification gating, subtitle
 * formatting, and compact transport button selection. Plain JDK, no Android APIs:
 *
 * <pre>
 * javac -d target/java-tests \
 *   crates/nsh-platform-android/java/com/longbridge/nsh/MediaSessionModel.java \
 *   crates/nsh-platform-android/tests/java/com/longbridge/nsh/MediaSessionModelTest.java
 * java -cp target/java-tests com.longbridge.nsh.MediaSessionModelTest
 * </pre>
 */
public final class MediaSessionModelTest {
    public static void main(String[] args) {
        MediaSessionModel m = new MediaSessionModel();
        check("idle at start", !m.active() && !m.showsNotification());
        check("no actions at start", m.notificationActions().length == 0);

        // Registering handlers alone activates media buttons without posting a blank notification card.
        Object[] none = new Object[0];
        check("setting actions changes state", m.apply(ints(3, 1, 1, 1), none));
        check("repeating identical actions is a no-op", !m.apply(ints(3, 1, 1, 1), none));
        check("handlers activate session without notification", m.active() && !m.showsNotification());
        check("accepts registered actions only",
                m.accepts("play") && m.accepts("pause") && m.accepts("stop") && !m.accepts("seekto"));
        check("paused/none prefers play + stop",
                Arrays.equals(m.notificationActions(), new String[] {"play", "stop"}));

        // Metadata with optional artist/album turns on the notification card.
        Object[] objs = new Object[] {"Blue Train", "John Coltrane", "Blue Train (Remastered)"};
        check("setting metadata changes state", m.apply(ints(1, 0, 1, 2), objs));
        check("metadata shows notification", m.active() && m.showsNotification());
        check("subtitle joins artist and album",
                "John Coltrane \u00b7 Blue Train (Remastered)".equals(m.subtitle()));

        // Omitting album or artist formats cleanly.
        check("artist-only metadata updates", m.apply(ints(1, 0, 1, -1), objs));
        check("artist-only subtitle", "John Coltrane".equals(m.subtitle()));
        check("title-only metadata updates", m.apply(ints(1, 0, -1, -1), objs));
        check("title-only subtitle is empty", "".equals(m.subtitle()));

        // Switching to playing flips the primary compact button to pause.
        check("playing state updates", m.apply(ints(2, MediaSessionModel.STATE_PLAYING), none));
        check("playing prefers pause + stop",
                Arrays.equals(m.notificationActions(), new String[] {"pause", "stop"}));

        // When pause is not registered while playing, play or stop still shows cleanly.
        m.apply(ints(3, 1, 0, 0), none);
        check("playing with only play handler keeps play",
                Arrays.equals(m.notificationActions(), new String[] {"play"}));
        m.apply(ints(3, 0, 0, 1), none);
        check("stop-only handler shows stop",
                Arrays.equals(m.notificationActions(), new String[] {"stop"}) && !m.accepts("play"));

        // Clearing metadata, state and handlers returns to fully inactive.
        check("clearing metadata updates", m.apply(ints(0), none));
        check("still active while playing", m.active() && m.showsNotification());
        check("resetting playback state to none updates", m.apply(ints(2, MediaSessionModel.STATE_NONE), none));
        check("notification hides when metadata and state are cleared", m.active() && !m.showsNotification());
        check("clearing handlers deactivates session", m.apply(ints(3, 0, 0, 0), none));
        check("completely idle after clearing everything", !m.active() && !m.showsNotification());

        System.out.println("MediaSessionModelTest: PASS");
    }

    private static ByteBuffer ints(int... values) {
        ByteBuffer b = ByteBuffer.allocate(values.length * 4).order(ByteOrder.LITTLE_ENDIAN);
        for (int v : values) b.putInt(v);
        b.flip();
        return b;
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }
}
