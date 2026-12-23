import { AudioPlayer, cleanup, MediaSession, type MediaMetadata, type MediaSessionPlaybackState, signal, Text, View } from "nsh";
import readySound from "../sounds/ready.wav";
import { LucideIcon } from "../icons";
import { alpha, Badge, Button, Caption, Card, colors, DemoPage, focusRing, hovered, radius, Row } from "../ui";

interface Track {
  title: string;
  artist?: string;
  album?: string;
}

const TRACKS: Track[] = [
  { title: "Morning Field Recording", artist: "Ada Lovelace", album: "Notes on the Engine" },
  { title: "Harbor Foghorn Study", artist: "Grace Hopper", album: "Compiler Tapes" },
  { title: "Late Night Rain" },
];

/**
 * `MediaSession` of `nsh`: publishes what plays (`metadata` and
 * `playbackState`) to the system's media controls (Lock Screen / Control
 * Center, notification shade, Windows SMTC, Linux MPRIS, `navigator.mediaSession`)
 * and lets hardware or system play / pause / stop controls drive the app.
 */
export function MediaSessionDemo() {
  const index = signal(0);
  const state = signal<MediaSessionPlaybackState>("none");
  const lastAction = signal("Waiting for play, pause or stop");
  const handlersEnabled = signal(true);

  let player: AudioPlayer | null = null;
  try {
    player = new AudioPlayer(readySound, { loop: true, volume: 0.25 });
  } catch {
    player = null;
  }

  const currentMetadata = (i: number): MediaMetadata => {
    const t = TRACKS[i];
    return {
      title: t.title,
      ...(t.artist ? { artist: t.artist } : {}),
      ...(t.album ? { album: t.album } : {}),
    };
  };

  const applyState = (next: MediaSessionPlaybackState, source: string) => {
    state.set(next);
    if (next === "none") {
      MediaSession.metadata = null;
      MediaSession.playbackState = "none";
      player?.pause();
      void player?.seek(0);
    } else {
      MediaSession.metadata = currentMetadata(index());
      MediaSession.playbackState = next;
      if (next === "playing") {
        void player?.play().catch(() => {});
      } else {
        player?.pause();
      }
    }
    lastAction.set(source);
  };

  const selectTrack = (nextIndex: number) => {
    index.set(nextIndex);
    const current = state() === "none" ? "playing" : state();
    state.set(current);
    MediaSession.metadata = currentMetadata(nextIndex);
    MediaSession.playbackState = current;
    if (current === "playing") {
      void player?.play().catch(() => {});
    }
    lastAction.set(`Published "${TRACKS[nextIndex].title}" (${current})`);
  };

  const syncHandlers = (on: boolean) => {
    handlersEnabled.set(on);
    MediaSession.setActionHandler("play", on ? () => applyState("playing", "System sent play") : null);
    MediaSession.setActionHandler("pause", on ? () => applyState("paused", "System sent pause") : null);
    MediaSession.setActionHandler("stop", on ? () => applyState("none", "System sent stop") : null);
  };

  syncHandlers(true);

  cleanup(() => {
    MediaSession.setActionHandler("play", null);
    MediaSession.setActionHandler("pause", null);
    MediaSession.setActionHandler("stop", null);
    MediaSession.playbackState = "none";
    MediaSession.metadata = null;
    player?.dispose();
  });

  return (
    <DemoPage
      cards={[
        () => (
          <Card title="Now playing" subtitle="Drive playback here or from the system's media controls and headset keys">
            <Row first>
              <Button
                label={state() === "playing" ? "Pause" : "Play"}
                onPress={() =>
                  applyState(
                    state() === "playing" ? "paused" : "playing",
                    state() === "playing" ? "Paused from app" : "Playing from app",
                  )
                }
              />
              <Button
                label="Stop"
                variant="secondary"
                onPress={() => applyState("none", "Stopped and cleared metadata")}
              />
              <Badge label={state()} />
            </Row>
            <Row>
              <Button
                label={handlersEnabled() ? "Disable handlers" : "Enable handlers"}
                variant="ghost"
                onPress={() => {
                  const next = !handlersEnabled();
                  syncHandlers(next);
                  lastAction.set(next ? "Action handlers registered" : "Action handlers cleared");
                }}
              />
            </Row>
            <Caption label={lastAction()} />
          </Card>
        ),
        () => (
          <Card title="Tracks" subtitle="Selecting a track updates MediaSession.metadata">
            <View style={{ gap: 2 }}>
              {TRACKS.map((track, i) => (
                <View
                  role="button"
                  onPress={() => selectTrack(i)}
                  accessibilityLabel={`Select ${track.title}`}
                  focusable
                  focusVisibleStyle={focusRing()}
                  hoverStyle={hovered()}
                  activeStyle={{ backgroundColor: alpha(colors.text, 0.08) }}
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    gap: 12,
                    marginHorizontal: -8,
                    paddingHorizontal: 8,
                    paddingVertical: 8,
                    borderRadius: radius.inset,
                  }}
                >
                  <View style={{ flex: 1, gap: 2 }}>
                    <Text style={{ fontSize: 15, fontWeight: index() === i ? "600" : "400", color: colors.text }}>
                      {track.title}
                    </Text>
                    <Text style={{ fontSize: 13, color: colors.muted }}>
                      {[track.artist, track.album].filter(Boolean).join(" · ") || "Title only"}
                    </Text>
                  </View>
                  <LucideIcon
                    name={index() === i && state() === "playing" ? "pause" : "play"}
                    size={16}
                    tint={index() === i ? colors.accent : colors.faint}
                  />
                </View>
              ))}
            </View>
          </Card>
        ),
      ]}
    />
  );
}
