import { Animated, cleanup, createAnimatedValue, Easing, effect, mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

// A press starts a native animation (a 300 ms fade) and a frame loop. The
// page shows how far each one came, in milliseconds since the press, for a
// test that holds the app's clock (`clock.pause()`).
function App() {
  const started = signal(false);
  const frames = signal(0);
  const frameAt = signal(-1);
  const ended = signal(-1);
  const opacity = createAnimatedValue(0);
  // When the press started them, on the app's clock.
  let from = 0;
  const since = () => Math.round(performance.now() - from);
  effect(() => {
    if (!started()) return;
    let id = 0;
    const tick = () => {
      frames.set(frames() + 1);
      frameAt.set(since());
      id = requestAnimationFrame(tick);
    };
    id = requestAnimationFrame(tick);
    cleanup(() => cancelAnimationFrame(id));
  });
  return (
    <View class="flex-1 bg-background" style={{ padding: 12, gap: 8 }}>
      <View
        role="button"
        testID="start"
        style={{ alignSelf: "flex-start" }}
        onPress={() => {
          if (started()) return;
          from = performance.now();
          started.set(true);
          Animated.timing(opacity, { toValue: 1, duration: 300, easing: Easing.linear }).start(({ finished }) => {
            if (finished) ended.set(since());
          });
        }}
      >
        <Text class="text-foreground">Start</Text>
      </View>
      <View style={{ width: 120, height: 24, opacity, backgroundColor: "#2d7ff9" }} />
      <Text class="text-foreground">{`Frames ${frames()}`}</Text>
      <Text class="text-foreground">{`Frame at ${frameAt()} ms`}</Text>
      <Text class="text-foreground">{`Ended ${ended() < 0 ? "running" : `${ended()} ms`}`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
