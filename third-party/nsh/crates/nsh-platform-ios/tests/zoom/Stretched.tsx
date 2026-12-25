// An image `objectFit: "fill"` stretches (`Sharp.test.tsx`): 80 × 1600 pixels
// in a 160 × 160 point view, it needs all of its 80 columns. Decoded by the
// view's longer side alone it has 24 (on a 3× screen), and its edge blurs
// over some twenty pixels.
import { Image, mount, signal, Text, View } from "nsh";

/** 80 × 1600 pixels: the left half black, the right half red. */
const HALVES = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAFAAAAZAAQMAAADU2VdPAAAABlBMVEUAAAD/AAAb/40iAAAAPUlEQVR42u3GMQ0AAAwDoPo3vaUS+sNFUldRVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVXfrsSiKSYQrhQQAAAABJRU5ErkJggg==";

function App() {
  const loaded = signal("none");
  return (
    <View style={{ flex: 1, backgroundColor: "#ffffff", paddingTop: 60, alignItems: "center" }}>
      <Image
        src={HALVES}
        onLoad={(e) => loaded.set(`${e.size.width}x${e.size.height}`)}
        style={{ width: 160, height: 160, objectFit: "fill" }}
      />
      <Text>{`loaded:${loaded()}`}</Text>
    </View>
  );
}

mount(App);
