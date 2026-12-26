import { Input } from "nsh/base";
import { keyboardFrame, mount, Scroll, signal, Text, View } from "nsh";

/** A field above three scroll views, one for each
 * `keyboardShouldPersistTaps`, each with a button and blank space, and one
 * more field in the first. */
function App() {
  const focus = signal("none");
  const presses = signal(0);
  const released = signal(0);
  const field = (id: string) => (
    <Input
      testID={id}
      onFocus={() => focus.set(id)}
      onBlur={() => {
        if (focus() === id) focus.set("none");
      }}
      style={{ height: 40, padding: 8, backgroundColor: "#eeeeee" }}
    />
  );
  const button = (id: string) => (
    <View testID={id} role="button" onPress={() => presses.set(presses() + 1)} style={{ height: 32, backgroundColor: "#dddddd" }}>
      <Text>{id}</Text>
    </View>
  );
  return (
    <View style={{ flex: 1, paddingTop: 64, paddingHorizontal: 16, backgroundColor: "#ffffff" }}>
      <Text>{keyboardFrame().height > 0 ? "keyboard:up" : "keyboard:down"}</Text>
      <Text>{`focus:${focus()}`}</Text>
      <Text>{`presses:${presses()}`}</Text>
      <Text>{`released:${released()}`}</Text>
      {field("name")}
      <Scroll style={{ height: 180, flexGrow: 0 }}>
        {button("never-button")}
        <View testID="never-blank" style={{ height: 32 }} />
        <View
          testID="responder"
          onStartShouldSetResponder={() => true}
          onResponderRelease={() => released.set(released() + 1)}
          style={{ height: 32, backgroundColor: "#cccccc" }}
        />
        {field("other")}
        <View testID="stop" focusable onFocus={() => focus.set("stop")} onBlur={() => { if (focus() === "stop") focus.set("none"); }} style={{ height: 32, backgroundColor: "#bbbbbb" }} />
      </Scroll>
      <Scroll keyboardShouldPersistTaps="handled" style={{ height: 72, flexGrow: 0 }}>
        {button("handled-button")}
        <View testID="handled-blank" style={{ height: 32 }} />
      </Scroll>
      <Scroll keyboardShouldPersistTaps="always" style={{ height: 72, flexGrow: 0 }}>
        {button("always-button")}
        <View testID="always-blank" style={{ height: 32 }} />
      </Scroll>
    </View>
  );
}

mount(App);
