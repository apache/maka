import { keymap, mount, signal, Text, View } from "nsh";
import type { InputRef } from "nsh";
import { Input } from "nsh/base";

let other: InputRef | undefined;

function App() {
  const focused = signal("none");
  const field = (id: string, props = {}) => (
    <Input
      testID={id}
      style={{ width: 200, height: 48 }}
      defaultValue="Text"
      onFocus={() => focused.set(id)}
      {...props}
    />
  );
  keymap.bind("escape", () => other?.focus(), { when: "always", overFocused: true });
  return (
    // `app.press` needs a view that takes presses under the point.
    <View style={{ padding: 16, gap: 8 }} onPress={() => {}}>
      <Text>{`Focus: ${focused()}`}</Text>
      {field("area", { multiline: true })}
      {field("line")}
      {field("masked", { masked: true })}
      {field("other", { multiline: true, ref: (ref: InputRef | null) => { other = ref ?? undefined; } })}
    </View>
  );
}

mount(App);
