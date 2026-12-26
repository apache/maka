import { Canvas, createAnimatedValue, mount, Text, View } from "nsh";
import { Input } from "nsh/base";

const animated = createAnimatedValue(0);

// What BoldTextRegression.java reads as the system's bold text goes on and off.
mount(() => (
  <View style={{ flex: 1, backgroundColor: "#ffffff", paddingTop: 100, paddingLeft: 20, gap: 20, alignItems: "flex-start" }}>
    <Text style={{ fontSize: 24, color: "#000000" }}>Total assets</Text>
    {/* As wide in every weight: drawn again though nothing in the layout moves. */}
    <Text style={{ fontSize: 24, color: "#000000", fontFamily: "monospace" }}>1234567890</Text>
    <Text style={{ fontSize: 24, color: "#000000", fontWeight: "900" }}>Heaviest</Text>
    <Input defaultValue="A field" style={{ fontSize: 24, color: "#000000", width: 200 }} />
    {/* In a registered font, whose own heavier glyphs are of another width. */}
    <Text style={{ fontSize: 24, color: "#000000", fontFamily: "Roboto Flex" }}>Brand 123</Text>
    <Input defaultValue="Brand 123" style={{ fontSize: 24, color: "#000000", fontFamily: "Roboto Flex", width: 200 }} />
    <Canvas
      draw={(cx) => {
        cx.font = "24px sans-serif";
        cx.fillStyle = "#000000";
        cx.fillText("Drawn text", 0, 30);
        // What is before an animated value is recorded once, for the frames that change it.
        cx.fillRect(0, 34, animated, 2);
      }}
      style={{ width: 200, height: 40 }}
    />
  </View>
));
