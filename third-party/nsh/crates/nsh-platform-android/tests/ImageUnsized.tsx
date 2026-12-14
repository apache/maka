import { Image, mount, signal, Text, View } from "nsh";

// A 4×2 PNG.
const photo =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAQAAAACCAIAAADwyuo0AAAAEElEQVR4nGOQqEqAIwZkDgBgKgeRX8jc0AAAAABJRU5ErkJggg==";
// A 40×20 SVG.
const drawing =
  "data:image/svg+xml;utf8," +
  encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20" fill="#187a60"/></svg>');

type Size = { width: number; height: number };

// No size until the image reports its own: the box starts at 0 × 0 (as a
// remote image's does; a `data:` URI's natural size is known up front).
function Sized(props: { src: string; testID: string; label: string }) {
  const natural = signal<Size | null>(null);
  const style = () => {
    const size = natural();
    return size ? { width: 120, height: (120 * size.height) / size.width } : { width: 0, height: 0 };
  };
  return (
    <View style={{ alignItems: "center", gap: 8 }}>
      <Text class="text-foreground">
        {natural() ? `${props.label} ${natural()!.width}×${natural()!.height}` : `${props.label} loading`}
      </Text>
      <Image testID={props.testID} src={props.src} onLoad={(e) => natural.set(e.size)} style={style()} />
    </View>
  );
}

function App() {
  return (
    <View class="bg-background" style={{ flex: 1, paddingTop: 64, alignItems: "center", gap: 24 }}>
      <Sized src={photo} testID="photo" label="Photo" />
      <Sized src={drawing} testID="drawing" label="Drawing" />
    </View>
  );
}

mount(App);
