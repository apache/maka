import { Input } from "nsh/base";
import { mount, Scroll, signal, Text, View } from "nsh";

/** A scroll view that keeps the keyboard for handled taps, with a field, a
 * button, a button an icon is drawn over (a view that takes no touches),
 * and empty space: whether the field keeps the focus, and the presses. */
function App() {
  const focused = signal(false);
  const presses = signal(0);
  const button = { width: 120, height: 48, marginTop: 12, backgroundColor: "#dddddd" };
  return (
    <View style={{ flex: 1, paddingTop: 64, backgroundColor: "#ffffff" }}>
      <Text>{focused() ? "Focused: yes" : "Focused: no"}</Text>
      <Text>{`Presses: ${presses()}`}</Text>
      <Scroll keyboardShouldPersistTaps="handled" style={{ flex: 1 }}>
        <Input
          testID="field"
          placeholder="Type here"
          onFocus={() => focused.set(true)}
          onBlur={() => focused.set(false)}
          style={{ width: 240, height: 44, padding: 8, backgroundColor: "#eeeeee" }}
        />
        <View testID="button" role="button" onPress={() => presses.set(presses() + 1)} style={button} />
        <View style={{ position: "relative", width: 120, marginTop: 12 }}>
          <View
            testID="covered"
            role="button"
            onPress={() => presses.set(presses() + 1)}
            style={{ ...button, marginTop: 0 }}
          />
          <View
            style={{
              pointerEvents: "none",
              position: "absolute",
              top: 0,
              right: 0,
              bottom: 0,
              left: 0,
              alignItems: "center",
              justifyContent: "center",
            }}
          >
            <Text>×</Text>
          </View>
        </View>
        <View testID="blank" style={{ height: 200 }} />
      </Scroll>
    </View>
  );
}

mount(App);
