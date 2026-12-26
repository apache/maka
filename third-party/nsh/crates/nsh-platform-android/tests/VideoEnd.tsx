import { mount, signal, Text, Video, type VideoRef, View } from "nsh";
import clip from "./fixtures/one-second.mp4";

const ends = signal(0);
// Progress events since the last end, and the time in the one before it.
const after = signal(0);
const last = signal(0);
let video!: VideoRef;

mount(() => (
  <View style={{ flex: 1, paddingTop: 64 }}>
    <Text onPress={() => video.seek(0)}>Restart</Text>
    <Text>{`ends ${ends()}, last ${last()}, after ${after()}`}</Text>
    <Video
      ref={(v) => (video = v)}
      src={clip}
      muted
      progressUpdateInterval={50}
      onProgress={({ currentTime }) => {
        last.set(currentTime);
        after.set(after() + 1);
      }}
      onEnd={() => {
        ends.set(ends() + 1);
        after.set(0);
      }}
      style={{ width: 160, height: 120 }}
    />
  </View>
));
