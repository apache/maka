package com.longbridge.nsh;

import java.nio.ByteBuffer;
import java.util.Objects;

/**
 * The state {@code encode.rs} sends for {@code MediaSession} (command opcode 71), kept free of Android types so its
 * protocol decoding, compact action layout and teardown rules are tested on the plain JDK
 * ({@code MediaSessionModelTest}).
 */
final class MediaSessionModel {
    static final int STATE_NONE = 0;
    static final int STATE_PLAYING = 1;
    static final int STATE_PAUSED = 2;

    private static final String[] NO_ACTIONS = new String[0];

    String title;
    String artist;
    String album;
    int playbackState = STATE_NONE;
    boolean canPlay;
    boolean canPause;
    boolean canStop;

    /**
     * Reads one sub-command after opcode 71 ({@code encode.rs} {@code Command::MediaSession}) and returns whether the
     * session state changed.
     */
    boolean apply(ByteBuffer b, Object[] objects) {
        switch (b.getInt()) {
            case 0: {
                if (title == null && artist == null && album == null) return false;
                title = null;
                artist = null;
                album = null;
                return true;
            }
            case 1: {
                String nextTitle = (String) objects[b.getInt()];
                String nextArtist = optString(b, objects);
                String nextAlbum = optString(b, objects);
                if (Objects.equals(title, nextTitle)
                        && Objects.equals(artist, nextArtist)
                        && Objects.equals(album, nextAlbum)) {
                    return false;
                }
                title = nextTitle;
                artist = nextArtist;
                album = nextAlbum;
                return true;
            }
            case 2: {
                int next = b.getInt();
                if (next < STATE_NONE || next > STATE_PAUSED) next = STATE_NONE;
                if (playbackState == next) return false;
                playbackState = next;
                return true;
            }
            case 3: {
                boolean nextPlay = b.getInt() != 0;
                boolean nextPause = b.getInt() != 0;
                boolean nextStop = b.getInt() != 0;
                if (canPlay == nextPlay && canPause == nextPause && canStop == nextStop) return false;
                canPlay = nextPlay;
                canPause = nextPause;
                canStop = nextStop;
                return true;
            }
            default:
                return false;
        }
    }

    private static String optString(ByteBuffer b, Object[] objects) {
        int i = b.getInt();
        return i >= 0 ? (String) objects[i] : null;
    }

    void clear() {
        title = null;
        artist = null;
        album = null;
        playbackState = STATE_NONE;
        canPlay = false;
        canPause = false;
        canStop = false;
    }

    /** Whether the app currently claims an OS {@code MediaSession}. */
    boolean active() {
        return title != null || playbackState != STATE_NONE || canPlay || canPause || canStop;
    }

    /**
     * Whether the {@code Notification.MediaStyle} card should be posted: registering action handlers alone before any
     * metadata or playback state is set claims media buttons without showing a blank notification card.
     */
    boolean showsNotification() {
        return title != null || playbackState != STATE_NONE;
    }

    /** Whether {@code action} has a registered JS/Rust handler right now. */
    boolean accepts(String action) {
        if ("play".equals(action)) return canPlay;
        if ("pause".equals(action)) return canPause;
        if ("stop".equals(action)) return canStop;
        return false;
    }

    /** The notification's secondary line ({@code artist}, {@code album}, or {@code artist · album}), or {@code ""}. */
    String subtitle() {
        boolean hasArtist = artist != null && !artist.isEmpty();
        boolean hasAlbum = album != null && !album.isEmpty();
        if (hasArtist && hasAlbum) return artist + " \u00b7 " + album;
        if (hasArtist) return artist;
        if (hasAlbum) return album;
        return "";
    }

    /**
     * The transport buttons shown in the compact media notification (at most 2: the primary play/pause action for the
     * current playback state, followed by stop when registered).
     */
    String[] notificationActions() {
        String primary = null;
        if (playbackState == STATE_PLAYING) {
            if (canPause) primary = "pause";
            else if (canPlay) primary = "play";
        } else {
            if (canPlay) primary = "play";
            else if (canPause) primary = "pause";
        }
        if (primary != null && canStop) return new String[] {primary, "stop"};
        if (primary != null) return new String[] {primary};
        if (canStop) return new String[] {"stop"};
        return NO_ACTIONS;
    }
}
