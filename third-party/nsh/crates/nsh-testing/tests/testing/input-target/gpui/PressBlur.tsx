// A press outside a focused Input ends its editing on GPUI as on the other
// desktops (#6513): the keymap's `notEditing` keys reach the app again.
import { keymap, mount, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";

const text = signal("");
const presses = signal(0);
const shortcut = signal(0);
keymap.bind("k", () => shortcut.set(shortcut() + 1), { when: "notEditing" });

function App() {
  return (
    <View class="flex-1 p-4 gap-4">
      <Input testID="field" value={text()} onChange={(e) => text.set(e.value)} class="h-8 w-40" />
      <Button testID="button" onPress={() => presses.set(presses() + 1)}>
        Button
      </Button>
      <Text>{`presses: ${presses()} shortcut: ${shortcut()}`}</Text>
    </View>
  );
}

mount(App);
