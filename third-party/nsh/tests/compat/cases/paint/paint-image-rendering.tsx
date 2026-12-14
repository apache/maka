// A case of the API's test suite (docs/dev/compatibility.md): how an
// image's pixels scale (`imageRendering`, CSS's `image-rendering`:
// `"auto"` or `"pixelated"`), and a change the app makes.
import { Image, Text, View, signal } from "nsh";

const SRC = "https://example.com/sprite.png";

function PaintImageRendering() {
  const wide = signal(false);
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <Text>Image rendering</Text>
      <View testID="widen" onPress={() => wide.set(true)}>
        <Text>Widen</Text>
      </View>
      <Image testID="smooth" src={SRC} style={{ width: 48, height: 48 }} />
      <Image testID="pixelated" src={SRC} style={{ width: 48, height: 48, imageRendering: "pixelated" }} />
      <Image testID="auto" src={SRC} style={{ width: 48, height: 48, imageRendering: "auto" }} />
      <Image
        testID="pixelated-wide"
        src={SRC}
        style={{ width: wide() ? 96 : 48, height: 48, imageRendering: "pixelated" }}
      />
    </View>
  );
}

export default PaintImageRendering;
