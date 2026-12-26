// An image zoomed in by a `zoomTo` (`Sharp.test.tsx`): 2000 × 400 pixels
// shown 40 × 8 points, it is decoded at that size (120 pixels wide on a 3×
// screen), so zoomed in twelve times it blurs unless it is decoded again at
// its zoomed size once the zoom ends.
import { Image, mount, Scroll, signal, Text, View } from "nsh";
import type { ScrollRef } from "nsh";
import fs from "fs/promises";
import { join } from "path";

/** 2000 × 400 pixels: the left half black, the right half red. */
const HALVES = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAB9AAAAGQAQMAAADMfmlsAAAABlBMVEUAAAD/AAAb/40iAAABoUlEQVR42u3PMQEAAAwCIPuX3jJ4+UADkqVbirq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6unrjATN5mA/ER9k6AAAAAElFTkSuQmCC";
const ZOOM = 12;

function App() {
  const zoom = signal("none");
  const loaded = signal("none");
  const source = signal(HALVES);
  let zoomer: ScrollRef | undefined;
  // The same image as a file, as a photo of the device is.
  const useFile = async () => {
    const file = join(process.dataDir!, "halves.png");
    await fs.writeFile(file, new Uint8Array(await (await fetch(HALVES)).arrayBuffer()));
    loaded.set("none");
    source.set(file);
  };
  // Around the middle of the image, where its halves meet.
  const zoomIn = (animated: boolean) => zoomer?.zoomTo({ scale: ZOOM, x: 100, y: 100, animated });
  return (
    <View style={{ flex: 1, backgroundColor: "#ffffff", paddingTop: 60 }}>
      <Scroll
        ref={(node) => (zoomer = node)}
        minimumZoomScale={1}
        maximumZoomScale={ZOOM}
        scrollbar={false}
        onScroll={(e) => zoom.set(e.zoomScale.toFixed(1))}
        style={{ height: 240 }}
      >
        <View style={{ width: 200, height: 200 }}>
          <Image
            src={source()}
            onLoad={(e) => loaded.set(`${source() === HALVES ? "" : "file:"}${e.size.width}x${e.size.height}`)}
            style={{ position: "absolute", left: 80, top: 96, width: 40, height: 8 }}
          />
        </View>
      </Scroll>
      <Text>{`zoom:${zoom()}`}</Text>
      <Text>{`loaded:${loaded()}`}</Text>
      <View style={{ flexDirection: "row", gap: 16, height: 44, alignItems: "center" }}>
        <Text onPress={() => zoomIn(true)}>Ease in</Text>
        <Text onPress={() => zoomIn(false)}>Jump in</Text>
        <Text onPress={useFile}>From a file</Text>
      </View>
    </View>
  );
}

mount(App);
