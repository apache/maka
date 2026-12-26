import { Image, mount, signal, Text, View } from "nsh";

/** A blue square inside `levels` groups. */
const nested = (levels: number) =>
  "data:image/svg+xml," + encodeURIComponent(
    '<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">' + "<g>".repeat(levels)
      + '<rect width="10" height="10" fill="#00f"/>' + "</g>".repeat(levels) + "</svg>",
  );

/** An SVG nested much deeper than drawings are, but not past what is read. */
function App() {
  const state = signal("loading");
  return (
    <View testID="root" style={{ flex: 1, backgroundColor: "#ffffff", paddingTop: 80 }}>
      <Text>{`state=${state()}`}</Text>
      <View testID="picture" style={{ width: 100, height: 100 }}>
        <Image src={nested(300)} fadeDuration={0} onLoad={() => state.set("loaded")} onError={() => state.set("error")}
          style={{ width: 100, height: 100 }} />
      </View>
    </View>
  );
}

mount(() => <App />);
