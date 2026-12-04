import { keymap, mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

// Named actions and the JSON keymap (`keymap.load`, `keymap.bind(keys,
// action)`, `keymap.onAction`); for `keymap-actions.test.tsx`.

function App() {
  const log = signal("none");
  keymap.load([{ bindings: { "mod+k": "demo::Search", f3: ["demo::Step", { amount: 10 }] } }]);
  keymap.onAction("demo::Search", (e) => log.set(`search ${e.keystroke}`));
  keymap.onAction("demo::Step", (e) => log.set(`step ${e.args.amount}`));
  keymap.onAction("demo::Other", () => log.set("other"));
  const button = (id: string, onPress: () => void) => (
    <View testID={id} style={{ width: 8, height: 8 }} onPress={onPress} />
  );
  return (
    <View style={{ flex: 1, paddingTop: 20 }}>
      <View style={{ flexDirection: "row" }}>
        {button("rebind", () => keymap.bind("mod+k", "demo::Other"))}
        {button("unbind", () => keymap.bind("f3", null))}
      </View>
      <Text>{`log ${log()}`}</Text>
    </View>
  );
}

mount(() => (
  <Window id="main">
    <App />
  </Window>
));
