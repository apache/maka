// `keyboardDismissMode="interactive"`: the keyboard follows the finger that drags the list into it.
import { mount, Scroll, signal, Text, View } from "nsh";
import { Input } from "nsh/base";

const focused = signal(false);

mount(() => (
  <View style={{ flex: 1, paddingTop: 40, paddingBottom: "env(keyboard-inset-height)" }}>
    <Text>{focused() ? "field focused" : "field blurred"}</Text>
    <Input
      testID="field"
      placeholder="field"
      onFocus={() => focused.set(true)}
      onBlur={() => focused.set(false)}
      style={{ height: 44, borderWidth: 1 }}
    />
    <Scroll testID="list" keyboardDismissMode="interactive" style={{ flex: 1 }}>
      {Array.from({ length: 60 }, (_, i) => (
        <Text style={{ height: 40 }}>{`row ${i}`}</Text>
      ))}
    </Scroll>
    <View testID="bar" style={{ height: 44, backgroundColor: "#2563eb" }} />
  </View>
));
