import { createAnimatedValue, mount, PanResponder, signal, Text, View } from "nsh";

// A pad that follows the finger and fades in; it shows the speed (points
// per second) a PanResponder reports on release.
function App() {
  const result = signal("none");
  const y = createAnimatedValue(0);
  const alpha = createAnimatedValue(0);
  void alpha.timing(1, { duration: 200 });
  let start = 0;
  const handlers = PanResponder.create({
    onStartShouldSetPanResponder: () => true,
    onPanResponderGrant: (e) => {
      start = e.nativeEvent.timestamp;
    },
    onPanResponderMove: (_, g) => {
      y.set(g.dy);
    },
    onPanResponderRelease: (e, g) => {
      const ms = Math.round(e.nativeEvent.timestamp - start);
      result.set(`speed:${Math.round(Math.hypot(g.vx, g.vy))} ms:${ms}`);
      void y.spring(0);
    },
  }).panHandlers;
  return (
    <View class="flex-1 items-center justify-center">
      <View
        testID="pad"
        style={{ width: 300, height: 300, opacity: alpha, transform: [{ translateY: y }] }}
        {...handlers}
      />
      <Text testID="result">{result()}</Text>
    </View>
  );
}

mount(App);
