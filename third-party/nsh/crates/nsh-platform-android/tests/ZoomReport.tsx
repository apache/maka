import { mount, Scroll, type ScrollRef, signal, Text, View } from "nsh";

function App() {
  const report = signal("none");
  let zoomer: ScrollRef | undefined;
  return (
    <View style={{ flex: 1, backgroundColor: "#ffffff", paddingTop: 60 }}>
      <Scroll
        ref={(node) => (zoomer = node)}
        minimumZoomScale={1}
        maximumZoomScale={4}
        onScroll={(e) => report.set(`${e.zoomScale.toFixed(1)} at ${Math.round(e.offset.x)},${Math.round(e.offset.y)}`)}
        style={{ width: 200, height: 200, flexGrow: 0 }}
      >
        <View style={{ width: 200, height: 200, backgroundColor: "#dddddd" }} />
      </Scroll>
      <Text>{`Zoom: ${report()}`}</Text>
      <Text onPress={() => zoomer?.zoomTo({ scale: 4, x: 100, y: 100, animated: false })}>Closer</Text>
      <Text onPress={() => zoomer?.zoomTo({ scale: 1, x: 100, y: 100, animated: false })}>Whole</Text>
    </View>
  );
}

mount(App);
