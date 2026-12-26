// A photo viewer as apps write one: each page of a horizontal pager holds a
// zoomable, centering scroll view whose photo is laid out at three times its
// shown size (sharp when zoomed in) and starts zoomed out to a third
// (`zoomScale` = `minimumZoomScale`). The square photo is smaller than the
// viewport, so `centerContent` centers it.
import { mount, Scroll, signal, Text, View } from "nsh";
import type { ScrollRef } from "nsh";

const HEIGHT = 600;
/** The photo is laid out at three times its shown size. */
const CONTENT_ZOOM = 3;
const BASE = 1 / CONTENT_ZOOM;

function App() {
  const width = signal(0);
  const zoom = signal("none");
  const offset = signal("none");
  const tapped = signal("none");
  let zoomer: ScrollRef | undefined;
  const side = () => Math.round(width() * 0.8) * CONTENT_ZOOM;
  return (
    <View style={{ flex: 1, paddingTop: 60 }} onLayout={({ bounds }) => width.set(bounds.size.width)}>
      <Text>{`zoom:${zoom()}`}</Text>
      <Text>{`offset:${offset()}`}</Text>
      <Text>{`tapped:${tapped()}`}</Text>
      <View style={{ flexDirection: "row", gap: 16, height: 44, alignItems: "center" }}>
        <Text onPress={() => zoomer?.zoomTo({ scale: BASE, animated: false })}>Same zoom</Text>
        <Text onPress={() => zoomer?.zoomTo({ scale: 2 * BASE, animated: false })}>Twice</Text>
        <Text onPress={() => zoomer?.zoomTo({ scale: BASE, animated: false })}>Back</Text>
        <Text onPress={() => zoomer?.zoomTo({ scale: BASE, animated: true })}>Ease</Text>
      </View>
      {width() > 0 && (
        <Scroll horizontal pagingEnabled scrollbar={false} style={{ height: HEIGHT }}>
          {[1, 2, 3].map((n) => (
            <Scroll
              ref={n === 1 ? (node) => (zoomer = node) : undefined}
              testID={n === 1 ? "viewer" : undefined}
              minimumZoomScale={BASE}
              maximumZoomScale={4 * BASE}
              zoomScale={BASE}
              centerContent
              scrollbar={false}
              onScroll={(e) => {
                if (n !== 1) return;
                zoom.set(e.zoomScale.toFixed(3));
                offset.set(`${Math.round(e.offset.x)},${Math.round(e.offset.y)}`);
              }}
              style={{ width: width(), height: HEIGHT }}
            >
              <View
                testID={n === 1 ? "photo" : undefined}
                onPress={(e) => tapped.set(`${Math.round(e.pagePosition.x)},${Math.round(e.pagePosition.y)}`)}
                style={{ width: side(), height: side(), backgroundColor: n === 1 ? "#e5484d" : "#3e63dd" }}
              />
            </Scroll>
          ))}
        </Scroll>
      )}
    </View>
  );
}

mount(App);
