// A `<Video>` given the clip (`clip.mp4`) as a `blob:` URL and as a `data:`
// URI. `VideoSources.test.tsx` runs it on the macOS host.
import { mount, signal, Text, Video, type VideoRef, View } from "nsh";
import { Window } from "nsh/desktop";
import { Button } from "nsh/base";

const clip = async () => new Uint8Array(await (await fetch("asset:/clip.mp4")).arrayBuffer());

function App() {
  let video!: VideoRef;
  const src = signal<string | undefined>(undefined);
  const paused = signal(true);
  const loads = signal(0);
  const duration = signal<number | null>(null);
  const run = signal<number | null>(null);
  const error = signal("none");
  let loaded = 0;
  // After an `await` nothing is batched: `src` is set on the video at once.
  const showBlob = async () => {
    const url = URL.createObjectURL(new Blob([await clip()], { type: "video/mp4" }));
    src.set(url);
    URL.revokeObjectURL(url);
  };
  const showData = async () => {
    src.set(`data:video/mp4;base64,${btoa(String.fromCharCode(...(await clip())))}`);
  };
  return (
    <View style={{ flex: 1, padding: 16, gap: 12 }}>
      <Video
        ref={video}
        src={src()}
        paused={paused()}
        muted
        style={{ width: 160, height: 160, backgroundColor: "#000000" }}
        onLoad={(e) => {
          loaded = Date.now();
          duration.set(e.duration);
          loads.set(loads() + 1);
        }}
        onEnd={() => run.set(Date.now() - loaded)}
        onError={(e) => error.set(e.message)}
      />
      <Text>{`Duration: ${duration()?.toFixed(1) ?? "none"}`}</Text>
      <Text>{`Loads: ${loads()}`}</Text>
      <Text>{`Run: ${run() ?? "none"}`}</Text>
      <Text>{`Error: ${error()}`}</Text>
      <Button onPress={showBlob} style={{ minHeight: 44 }}>
        <Text>Blob</Text>
      </Button>
      <Button onPress={showData} style={{ minHeight: 44 }}>
        <Text>Data</Text>
      </Button>
      <Button
        onPress={async () => {
          await showBlob();
          video.seek(2);
          paused.set(false);
        }}
        style={{ minHeight: 44 }}
      >
        <Text>Blob from 2 s</Text>
      </Button>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
