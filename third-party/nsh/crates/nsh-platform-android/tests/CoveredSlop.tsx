import { mount, signal, Text, View } from "nsh";

/** A 12 pt dot whose 30 pt hit slop lies under views that take no touches: a
 * backdrop over the whole stage and a ring around the dot, both
 * `pointerEvents: "none"`, as the gallery's Hit slop demo draws them. A touch
 * in the slop goes through them to the dot, as UIKit's hit test passes them
 * over; one past the slop reaches nothing. The marks show where to touch and
 * take no touches either. */
function App() {
  const taps = signal(0);
  const none = { pointerEvents: "none", position: "absolute" } as const;
  return (
    <View style={{ flex: 1, padding: 24, paddingTop: 64, gap: 24, backgroundColor: "#ffffff" }}>
      <Text>{`taps=${taps()}`}</Text>
      <View style={{ width: 200, height: 200, alignItems: "center", justifyContent: "center", backgroundColor: "#eeeeee" }}>
        <View style={{ ...none, left: 0, top: 0, right: 0, bottom: 0 }} />
        <View style={{ ...none, width: 72, height: 72, borderRadius: 36, backgroundColor: "#ffdddd" }} />
        <View
          onPress={() => taps.set(taps() + 1)}
          hitSlop={30}
          style={{ width: 12, height: 12, borderRadius: 6, backgroundColor: "#cc3333" }}
        />
        {/* Centers 19 pt right of the dot and 19 pt under it: in its slop. */}
        <View testID="right" style={{ ...none, left: 120, top: 95, width: 10, height: 10 }} />
        <View testID="below" style={{ ...none, left: 95, top: 120, width: 10, height: 10 }} />
        {/* Center 64 pt right of the dot: past its slop. */}
        <View testID="far" style={{ ...none, left: 165, top: 95, width: 10, height: 10 }} />
      </View>
    </View>
  );
}

mount(() => <App />);
