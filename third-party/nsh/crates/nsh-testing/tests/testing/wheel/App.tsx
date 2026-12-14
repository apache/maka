import { mount, signal, Text, View } from "nsh";

// A pad that zooms with Ctrl held over a wheel and otherwise counts
// how far the wheel turned.
function App() {
  const zoom = signal(100);
  const turned = signal(0);
  return (
    <View style={{ flex: 1 }}>
      <View
        testID="pad"
        onWheel={(e) => {
          if (e.modifiers.control) zoom.update((z) => z - Math.sign(e.delta.y) * 10);
          else turned.update((t) => t + e.delta.y);
        }}
        style={{ height: 200 }}
      >
        <Text>{`zoom ${zoom()}`}</Text>
        <Text>{`turned ${turned()}`}</Text>
      </View>
    </View>
  );
}

mount(App);
