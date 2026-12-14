import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

/** How many display frames the app asks for as it starts (a boot animation's). */
const FRAMES = 12;

function App() {
  const frames = signal(0);
  const now = signal(0);
  const due = signal("not yet");
  const tick = () => {
    frames.set(frames() + 1);
    now.set(performance.now());
    if (frames() < FRAMES) requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);
  // Due half a second after the app opened.
  setTimeout(() => due.set("fired"), 500);
  return (
    <View style={{ flex: 1 }}>
      <Text>{`Frames: ${frames()}`}</Text>
      <Text>{`Now: ${now()}`}</Text>
      <Text>{`Due: ${due()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
