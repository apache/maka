import { Image, mount, View } from "nsh";

// 1600 × 80 pixels: the upper half black, the lower half red.
const HALVES =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAABkAAAABQAQMAAAB7xCtFAAAABlBMVEUAAAD/AAAb/40iAAAAQ0lEQVR42u3PMQ0AAAgDsPk3DRZ2cZDWQRMAAAAAAAAAoDZPiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIHFgrlSKS1KZHVgAAAABJRU5ErkJggg==";

function App() {
  return (
    <View testID="root" style={{ flex: 1, backgroundColor: "#ffffff", paddingTop: 80, alignItems: "center" }}>
      <Image testID="halves" src={HALVES} fadeDuration={0} style={{ width: 60, height: 60, objectFit: "fill" }} />
    </View>
  );
}

mount(App);
