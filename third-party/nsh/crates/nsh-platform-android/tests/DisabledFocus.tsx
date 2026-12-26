import { Input } from "nsh/base";
import { mount, signal, Text, View, type ViewRef } from "nsh";

/** Fields that turn off while they have the focus, on their own or with the view around them. */
function App() {
  const off = signal("");
  const log = signal("");
  let second: ViewRef | undefined;
  let never: ViewRef | undefined;
  let said: ViewRef | undefined;
  // Typing an "x" turns the field off, as a form does while it submits.
  const field = (name: string) => ({
    testID: name,
    style: { height: 36, margin: 4, backgroundColor: "#eeeeee" },
    onFocus: () => log.set(`${log()} +${name}`),
    onBlur: () => log.set(`${log()} -${name}`),
    onChange: ({ value }: { value: string }) => {
      if (!value.endsWith("x")) return;
      off.set(name);
      if (name === "first") second?.focus();
    },
  });
  return (
    <View style={{ flex: 1, paddingTop: 64, backgroundColor: "#ffffff" }}>
      <Text>{`off:${off()}`}</Text>
      <Text>{`log:${log()}`}</Text>
      <Input {...field("line")} disabled={off() === "line"} />
      <Input {...field("area")} multiline disabled={off() === "area"} />
      <View disabled={off() === "inside"}>
        <Input {...field("inside")} />
      </View>
      <Input {...field("first")} disabled={off() === "first"} />
      <Input {...field("second")} ref={(node) => (second = node)} />
      <Input {...field("never")} ref={(node) => (never = node)} disabled autoFocus />
      <View testID="ask" onPress={() => never?.focus()} style={{ height: 36, margin: 4 }}>
        <Text>ask</Text>
      </View>
      <Input {...field("said")} ref={(node) => (said = node)} accessibilityState={{ disabled: true }} />
      <View testID="ask-said" onPress={() => said?.focus()} style={{ height: 36, margin: 4 }}>
        <Text>ask said</Text>
      </View>
    </View>
  );
}

mount(App);
