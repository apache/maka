import { Image, mount, signal, Text, View } from "nsh";

// 800 × 40 pixels: red from 300 to 500, black at both sides.
const BAND =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAyAAAAAoAQMAAAA8BQzbAAAABlBMVEUAAAD/AAAb/40iAAAANklEQVR42u3NsQ0AIAwEsVcWYP8t2QAmQEqVAvn6k5NO6zzarb0yEAQCgUAgEAgEAoFAIP8jF5cEGTZIlidBAAAAAElFTkSuQmCC";

function App() {
  const none = signal(true);
  return (
    <View testID="root" style={{ flex: 1, backgroundColor: "#ffffff", paddingTop: 80, gap: 16, alignItems: "center" }}>
      <Image testID="band" src={BAND} fadeDuration={0} style={{ width: 40, height: 10, objectFit: none() ? "none" : "contain" }} />
      <View testID="switch" onPress={() => none.set(!none())}>
        <Text>{none() ? "none" : "contain"}</Text>
      </View>
    </View>
  );
}

mount(App);
