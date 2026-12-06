// A press outside a focused input ends its editing: the keymap's keys then
// reach the app instead of typing into the input.
import { keymap, mount, signal, Text, View } from "nsh";
import { Input } from "nsh/base";

const count = signal(0);
const rows = signal(0);
keymap.bind("k", () => count.set(count() + 1));

mount(() => (
  <View class="flex-1 p-4 gap-3 bg-black">
    <Input testID="field" autoCapitalize="none" class="h-10 text-white" />
    <View testID="row" class="h-10 bg-gray-800" onPress={() => rows.set(rows() + 1)}>
      <Text class="text-white">Row</Text>
    </View>
    <Text class="text-white">{`shortcut: ${count()} rows: ${rows()}`}</Text>
  </View>
));
