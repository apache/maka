import { keymap, mount, platform, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

// The platform's default keymap at runtime, with the platform's own key
// input: the default `command::Toggle` (Cmd+Shift+P on macOS, Ctrl+Shift+P
// on Windows and Linux) runs, the app's table rebinds it, `null` unbinds it
// and a later binding brings it back; for `keymap-defaults.test.tsx`.

function App() {
  const log = signal("none");
  const count = signal(0);
  const ran = (what: string) => () => {
    count.set(count() + 1);
    log.set(`${what} ${count()}`);
  };
  keymap.onAction("command::Toggle", (e) => {
    count.set(count() + 1);
    log.set(`toggle ${e.keystroke} ${count()}`);
  });
  keymap.onAction("app::Other", ran("other"));
  keymap.load([{ bindings: { "mod+k": ["app::Step", { amount: 10 }] } }]);
  keymap.onAction("app::Step", (e) => {
    count.set(count() + 1);
    log.set(`step ${e.args.amount} ${count()}`);
  });
  const button = (id: string, onPress: () => void) => (
    <View testID={id} style={{ width: 12, height: 12, backgroundColor: "#888" }} onPress={onPress} />
  );
  return (
    <View style={{ flex: 1, paddingTop: 20, gap: 8 }}>
      <Text>{`Platform: ${platform.os}`}</Text>
      <Text>{`label ${keymap.label("mod+shift+p")}`}</Text>
      <View style={{ flexDirection: "row", gap: 8 }}>
        {button("rebind", () => keymap.load([{ bindings: { "mod+shift+p": "app::Other" } }]))}
        {button("unbind", () => keymap.bind("mod+shift+p", null))}
        {button("restore", () => keymap.bind("mod+shift+p", "command::Toggle"))}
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
