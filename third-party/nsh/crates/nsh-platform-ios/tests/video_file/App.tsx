// A video in the app's data directory, named by its absolute path and by
// its `file:` URL, as `fs.read` grants it. `App.test.tsx` runs it:
// `nsh test crates/nsh-platform-ios/tests/video_file --target ios`.
// clip.mp4: `ffmpeg -f lavfi -i testsrc=duration=3:size=64x64:rate=10 -c:v libx264 -profile:v baseline -pix_fmt yuv420p clip.mp4`
import { mount, signal, Text, Video, View } from "nsh";
import fs from "fs/promises";
import { join } from "path";

function Clip(props: { label: string; src: string }) {
  const state = signal("loading");
  return (
    <View style={{ gap: 4 }}>
      <Video
        src={props.src}
        muted
        style={{ width: 96, height: 96, backgroundColor: "#000000" }}
        onLoad={(e) => state.set(`duration ${e.duration.toFixed(1)}`)}
        onError={(e) => state.set(`error ${e.message}`)}
      />
      <Text>{`${props.label}: ${state()}`}</Text>
    </View>
  );
}

function App() {
  const path = signal<string | null>(null);
  const failed = signal("");
  (async () => {
    const bytes = new Uint8Array(await (await fetch("asset:/clip.mp4")).arrayBuffer());
    const file = join(process.dataDir!, "clip.mp4");
    await fs.writeFile(file, bytes);
    path.set(file);
  })().catch((e) => failed.set(String(e)));
  return (
    <View style={{ flex: 1, paddingTop: 64, paddingHorizontal: 16, gap: 12, backgroundColor: "#ffffff" }}>
      {() => {
        const file = path();
        return file ? (
          <View style={{ gap: 12 }}>
            <Clip label="path" src={file} />
            <Clip label="url" src={`file://${encodeURI(file)}`} />
          </View>
        ) : (
          <Text>{`copying ${failed()}`}</Text>
        );
      }}
    </View>
  );
}

mount(App);
