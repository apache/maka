import { mount, Scroll, signal, Text, View } from "nsh";

/** A zoomable scroll view whose content has only a vertical range (as wide
 * as the view, taller than it). At neutral zoom, a drag or fling across it
 * must leave the horizontal offset at 0. */
function App() {
  const max = signal(0);
  const y = signal(0);
  return (
    <View style={{ flex: 1, paddingTop: 64, backgroundColor: "#ffffff" }}>
      <Text>{`max=${Math.round(max())} y=${Math.round(y())}`}</Text>
      <Scroll
        testID="note"
        maximumZoomScale={4}
        onScroll={(e) => {
          max.set(Math.max(max(), Math.abs(e.offset.x)));
          y.set(e.offset.y);
        }}
        style={{ width: 300, height: 220, backgroundColor: "#f4f4f4" }}
      >
        <View style={{ width: 300, height: 800, backgroundColor: "#dde6ff" }} />
      </Scroll>
    </View>
  );
}

mount(() => <App />);
