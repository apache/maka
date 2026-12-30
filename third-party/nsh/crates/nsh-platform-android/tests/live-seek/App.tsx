import { AudioPlayer, mount, signal, Text, Video, type VideoRef, View } from "nsh";

// Served by run.py, as MP3s without a length: one that goes on for good, and one that ends after a second.
const radio = "http://127.0.0.1:8786/radio.mp3";
const short = "http://127.0.0.1:8786/short.mp3";

const src = signal<string | undefined>(undefined);
const paused = signal(false);
const duration = signal(0);
const time = signal(0);
const ends = signal(0);
const error = signal("none");
let video!: VideoRef;
let player: AudioPlayer | undefined;

function listen(source: string) {
  player = new AudioPlayer(source);
  player.on("load", (e) => duration.set(e.duration));
  player.on("progress", (e) => time.set(e.currentTime));
  player.on("end", () => ends.set(ends() + 1));
  player.on("error", (e) => error.set(e.message));
  player.play().catch((e) => error.set(e.message));
}

mount(() => (
  <View style={{ flex: 1, paddingTop: 64 }}>
    <Text
      onPress={() => {
        src.set(radio);
        video.seek(5);
      }}
    >
      Watch and seek
    </Text>
    <Text
      onPress={() => {
        paused.set(true);
        src.set(radio);
      }}
    >
      Open paused
    </Text>
    <Text onPress={() => paused.set(false)}>Unpause</Text>
    <Text onPress={() => video.seek(5)}>Seek the video</Text>
    <Text
      onPress={() => {
        listen(radio);
        player?.seek(5);
      }}
    >
      Listen and seek
    </Text>
    <Text onPress={() => player?.seek(5)}>Seek the audio</Text>
    <Text onPress={() => listen(short)}>Listen to the short one</Text>
    <Text onPress={() => player?.play().catch((e) => error.set(e.message))}>Play again</Text>
    <Text>{`no duration ${duration() < 0 || duration() === Infinity}`}</Text>
    <Text>{`played ${time() > 1}, ${time() > 3}, ends ${ends()}, error ${error()}`}</Text>
    <Video
      ref={(v) => (video = v)}
      src={src()}
      paused={paused()}
      muted
      onLoad={(e) => duration.set(e.duration)}
      onProgress={(e) => time.set(e.currentTime)}
      onError={(e) => error.set(e.message)}
      style={{ width: 160, height: 120 }}
    />
  </View>
));
