// Uses only bundled bytes, not the file grants of the path regression.
import { mount, signal, Text, Video, type VideoRef, View } from "nsh";

async function start() {
  const bytes = await (await fetch("asset:/clip.mp4")).arrayBuffer();
  const url = URL.createObjectURL(new Blob([bytes], { type: "video/mp4" }));
  const src = signal(url);
  const state = signal("loading");
  let player!: VideoRef;
  mount(() => (
    <View>
      <Video
        ref={player}
        src={src()}
        paused
        muted
        style={{ width: 96, height: 96 }}
        onLoad={() => {
          URL.revokeObjectURL(url);
          player.seek(2);
        }}
        onProgress={({ currentTime }) => {
          if (currentTime >= 1.9 && src() === url) src.set(url + "#retry");
        }}
        onError={({ message }) => state.set(src() !== url ? "retry: " + message : message)}
      />
      <Text>{state()}</Text>
    </View>
  ));
}

void start();
