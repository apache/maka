import { AudioPlayer, mount, signal, Text, Video, View } from "nsh";
import tone from "./tone.mp4";

const heard = signal(0);
const muted = signal(0);
const state = signal("idle");
const player = new AudioPlayer(tone);
setInterval(() => state.set(player.state), 100);

mount(() => (
  <View style={{ flex: 1, paddingTop: 64 }}>
    <Text onPress={() => player.play()}>Play</Text>
    <Text>{`${heard()} ${muted()} ${state()}`}</Text>
    <Video src={tone} onProgress={(e) => heard.set(e.currentTime)} style={{ width: 90, height: 90 }} />
    <Video src={tone} muted onProgress={(e) => muted.set(e.currentTime)} style={{ width: 90, height: 90 }} />
  </View>
));
