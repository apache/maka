import { mount, Scroll, signal, Text, Video, View } from "nsh";
import clip from "./fixtures/one-second.mp4";

const played = signal(false);
const spot = { position: "absolute", width: 320, pointerEvents: "none" } as const;

mount(() => (
  <View style={{ flex: 1, paddingTop: 64 }}>
    <Text>{played() ? "played" : "waiting"}</Text>
    <Scroll testID="list" style={{ flex: 1 }}>
      <View style={{ height: 200 }} />
      <View style={{ width: 320, height: 180 }}>
        <Video
          src={clip}
          controls
          paused
          muted
          repeat
          progressUpdateInterval={50}
          onProgress={({ currentTime }) => {
            if (currentTime > 0) played.set(true);
          }}
          style={{ flex: 1 }}
        />
        {/* Where the test touches: the picture, and the play button. */}
        <View testID="picture" style={{ ...spot, top: 0, height: 80 }} />
        <View testID="play" style={{ ...spot, top: 100, height: 48 }} />
      </View>
      <View style={{ height: 1200 }} />
    </Scroll>
  </View>
));
