import { mount, signal, Text, Video, View } from "nsh";
// An 8-second clip cut off at 40%: it loads, plays for under a second and fails.
import clip from "./video-cut.mp4";

function App() {
  const errors = signal(0);
  const late = signal(0);
  const paused = signal(false);
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <Video
        src={clip}
        paused={paused()}
        progressUpdateInterval={50}
        style={{ width: 320, height: 180 }}
        onError={() => errors.set(errors() + 1)}
        onProgress={() => errors() > 0 && late.set(late() + 1)}
      />
      <View testID="toggle" onPress={() => paused.set(!paused())} style={{ height: 48 }}>
        <Text>{paused() ? "paused" : "playing"}</Text>
      </View>
      <Text>{`${errors()} errors, ${late()} progress events after`}</Text>
    </View>
  );
}

mount(App);
