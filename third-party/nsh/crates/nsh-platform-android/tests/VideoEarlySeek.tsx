import { mount, signal, Text, Video, type VideoRef, View } from "nsh";
import short from "./fixtures/one-second.mp4";
import clip from "./fixtures/three-seconds.mp4";

const src = signal<string | undefined>(undefined);
const paused = signal(false);
const ends = signal(0);
// Progress events from the middle of the three-second clip, which a clip started at 2 s never plays.
const middle = signal(0);
let video!: VideoRef;

mount(() => (
  <View testID="root" style={{ flex: 1, paddingTop: 64, backgroundColor: "#ffffff" }}>
    <Text
      onPress={() => {
        src.set(clip);
        video.seek(1);
        video.seek(2);
      }}
    >
      Open at 2 s
    </Text>
    <Text
      onPress={() => {
        src.set(short);
        video.seek(2);
      }}
    >
      Open after another
    </Text>
    <Text
      onPress={() => {
        paused.set(true);
        src.set(clip);
        video.seek(60);
      }}
    >
      Open paused past the end
    </Text>
    <Text>{`ends ${ends()}, middle ${middle() > 0}`}</Text>
    <Video
      testID="video"
      ref={(v) => (video = v)}
      src={src()}
      paused={paused()}
      muted
      progressUpdateInterval={50}
      onLoadStart={() => {
        // Opened, and not loaded yet: replaced with its seek still waiting.
        if (src() === short) src.set(clip);
      }}
      onProgress={({ currentTime }) => {
        if (currentTime > 0.3 && currentTime < 1.7) middle.set(middle() + 1);
      }}
      onEnd={() => ends.set(ends() + 1)}
      style={{ width: 160, height: 120 }}
    />
  </View>
));
