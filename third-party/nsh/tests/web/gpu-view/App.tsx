// The web check of GPU views (`crates/nsh-platform-web/web/gpu-view-browser.test.mjs`): a GPU view whose renderer
// clears its box to `color`, in a rounded box; a press on it switches the color; its `drawn` events show below it.
// Below, a renderer that starts to animate while it renders the new color shows the frames it has left.
import { gpuView, mount, signal, Text, View } from "nsh";
// Registers `fixture.fill` and `fixture.settle` (`native/src/lib.rs`).
import "fixture/native";

const Fill = gpuView<{ color: string }, { drawn: { color: string } }>("fixture.fill", {
  props: ["color"],
  events: ["drawn"],
});

const Settle = gpuView<{ color: string }, { drawn: { color: string; remaining: number } }>("fixture.settle", {
  props: ["color"],
  events: ["drawn"],
});

function App() {
  const color = signal("#ff0000");
  const drawn = signal("none");
  const settle = signal("none");
  return (
    <View style={{ flex: 1, padding: 20, backgroundColor: "#ffffff" }}>
      <View testID="press" onPress={() => color.set(color() === "#ff0000" ? "#00ff00" : "#ff0000")}>
        <Fill
          testID="fill"
          color={color()}
          onDrawn={(e) => drawn.set(e.color)}
          style={{ width: 200, height: 100, borderRadius: 24 }}
        />
      </View>
      <Text testID="drawn">{drawn()}</Text>
      <Settle
        color={color()}
        onDrawn={(e) => settle.set(`${e.color} ${e.remaining}`)}
        style={{ width: 200, height: 100 }}
      />
      <Text testID="settle">{settle()}</Text>
    </View>
  );
}

mount(() => <App />);
