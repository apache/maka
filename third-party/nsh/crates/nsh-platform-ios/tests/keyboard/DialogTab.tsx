import { Dialog, Input } from "nsh/base";
import { keymap, mount, signal, Text, View } from "nsh";

/** Two buttons behind a dialog that Command+, opens: two more buttons and
 * an input. Shows the focused control and the last one pressed. */
function App() {
  const open = signal(false);
  const focus = signal("none");
  const pressed = signal("none");
  keymap.bind("mod+,", () => open.set(true));
  const button = (name: string) => (
    <View
      role="button"
      testID={name}
      accessibilityLabel={name}
      onFocus={() => focus.set(name)}
      onPress={() => pressed.set(name)}
      style={{ height: 40, margin: 4, backgroundColor: "#dde3ea" }}
    >
      <Text>{name}</Text>
    </View>
  );
  return (
    <View style={{ flex: 1, paddingTop: 64, backgroundColor: "#ffffff" }}>
      <Text>{`focus:${focus()}`}</Text>
      <Text>{`pressed:${pressed()}`}</Text>
      {button("behind-a")}
      {button("behind-b")}
      <Dialog
        open={open()}
        animation="fade"
        accessibilityLabel="Dialog"
        onOpenChange={({ open: shown }) => !shown && open.set(false)}
        style={{ margin: "auto", width: 320 }}
      >
        <View style={{ padding: 16, gap: 8, backgroundColor: "#f4f5f7" }}>
          {button("inside-a")}
          {button("inside-b")}
          <Input testID="field" placeholder="field" onFocus={() => focus.set("field")} style={{ height: 40 }} />
        </View>
      </Dialog>
    </View>
  );
}

mount(App);
