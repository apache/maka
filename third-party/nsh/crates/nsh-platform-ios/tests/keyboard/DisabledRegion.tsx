import { Input } from "nsh/base";
import { mount, signal, Text, View, type ViewProps } from "nsh";

/** A disabled region between two stops (#4612): a pressable control and an
 * input inside a `disabled` view, and a stop before and after it. Tab and
 * Shift+Tab pass over the whole region. */
function App() {
  const focus = signal("none");
  const stop = { height: 32, backgroundColor: "#eeeeee", margin: 4 };
  const focusable = (name: string): ViewProps => ({
    testID: name,
    focusable: true,
    onPress: () => {},
    onFocus: () => focus.set(name),
    onBlur: () => focus.set("none"),
  });
  return (
    <View style={{ flex: 1, paddingTop: 64, backgroundColor: "#ffffff" }}>
      <Text>{`focus:${focus()}`}</Text>
      <View {...focusable("before")} style={stop}>
        <Text>before</Text>
      </View>
      <View testID="region" disabled accessibilityElementsHidden style={{ pointerEvents: "none" }}>
        <View {...focusable("inside")} style={stop}>
          <Text>inside</Text>
        </View>
        <Input
          testID="field"
          defaultValue="field"
          style={{ height: 32, margin: 4 }}
          onFocus={() => focus.set("field")}
          onBlur={() => focus.set("none")}
        />
      </View>
      <View {...focusable("after")} style={stop}>
        <Text>after</Text>
      </View>
    </View>
  );
}

mount(App);
