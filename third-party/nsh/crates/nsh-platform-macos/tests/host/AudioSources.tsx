// `AudioPlayer`s and a `Sound` of a `blob:` URL and a `data:` URI.
// `AudioSources.test.tsx` runs it on the macOS host.
import { AudioPlayer, mount, signal, Sound, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Button } from "nsh/base";

/** 0.3 s of silence: 8 kHz mono 16-bit PCM. */
function silence(): Uint8Array<ArrayBuffer> {
  const length = 4800;
  const bytes = new Uint8Array(44 + length);
  const view = new DataView(bytes.buffer);
  const text = (at: number, value: string) => {
    for (let i = 0; i < value.length; i++) bytes[at + i] = value.charCodeAt(i);
  };
  text(0, "RIFF");
  view.setUint32(4, 36 + length, true);
  text(8, "WAVEfmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, 1, true);
  view.setUint32(24, 8000, true);
  view.setUint32(28, 16000, true);
  view.setUint16(32, 2, true);
  view.setUint16(34, 16, true);
  text(36, "data");
  view.setUint32(40, length, true);
  return bytes;
}

const blobUrl = () => URL.createObjectURL(new Blob([silence()], { type: "audio/wav" }));

function App() {
  const loads = signal(0);
  const ends = signal(0);
  const sound = signal("none");
  const error = signal("none");
  // Kept: a player collected is closed.
  const players: AudioPlayer[] = [];
  const play = (src: string) => {
    const player = new AudioPlayer(src, { volume: 0 });
    players.push(player);
    player.on("load", () => loads.set(loads() + 1));
    player.on("end", () => ends.set(ends() + 1));
    player.on("error", (e) => error.set(e.message));
    return player;
  };
  return (
    <View style={{ flex: 1, padding: 16, gap: 12 }}>
      <Text>{`Loads: ${loads()}`}</Text>
      <Text>{`Ends: ${ends()}`}</Text>
      <Text>{`Sound: ${sound()}`}</Text>
      <Text>{`Error: ${error()}`}</Text>
      <Button
        onPress={() => {
          play(`data:audio/wav;base64,${btoa(String.fromCharCode(...silence()))}`).play();
        }}
        style={{ minHeight: 44 }}
      >
        <Text>Data</Text>
      </Button>
      <Button
        onPress={() => {
          const url = blobUrl();
          const player = play(url);
          URL.revokeObjectURL(url);
          player.play();
        }}
        style={{ minHeight: 44 }}
      >
        <Text>Blob</Text>
      </Button>
      <Button
        onPress={async () => {
          const url = blobUrl();
          const loading = Sound.load(url);
          URL.revokeObjectURL(url);
          sound.set((await loading).duration.toFixed(1));
        }}
        style={{ minHeight: 44 }}
      >
        <Text>Sound</Text>
      </Button>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
