import { mount, Scroll, signal, Text, View } from "nsh";

/** Presses of a touch on a scroll view itself (#6107): a zoomable Scroll's
 * margin beside its content, a list's rows and the box around a Scroll that
 * takes no presses. A drag that scrolls presses nothing, and a pressable
 * row keeps its press to itself. */
function App() {
  const zoom = signal(0);
  const list = signal(0);
  const row = signal(0);
  const card = signal(0);
  return (
    <View style={{ flex: 1, paddingTop: 64, gap: 8, backgroundColor: "#ffffff" }}>
      <Text>{`Zoom: ${zoom()} List: ${list()} Row: ${row()} Card: ${card()}`}</Text>
      <Scroll
        testID="zoom"
        maximumZoomScale={4}
        centerContent
        onPress={() => zoom.set(zoom() + 1)}
        style={{ height: 160, backgroundColor: "#eeeeee" }}
      >
        <View style={{ width: 60, height: 60, backgroundColor: "#4f46e5" }} />
      </Scroll>
      <Scroll testID="list" onPress={() => list.set(list() + 1)} style={{ height: 200, backgroundColor: "#f4f4f4" }}>
        <View testID="row" onPress={() => row.set(row() + 1)} style={{ height: 48, backgroundColor: "#dddddd" }}>
          <Text>Row</Text>
        </View>
        {Array.from({ length: 30 }, (_, i) => (
          <Text style={{ height: 40 }}>{`Line ${i}`}</Text>
        ))}
      </Scroll>
      <View testID="card" onPress={() => card.set(card() + 1)} style={{ padding: 12, backgroundColor: "#dde6ff" }}>
        <Scroll testID="cardScroll" style={{ height: 80 }}>
          <Text>Card content</Text>
        </Scroll>
      </View>
    </View>
  );
}

mount(App);
