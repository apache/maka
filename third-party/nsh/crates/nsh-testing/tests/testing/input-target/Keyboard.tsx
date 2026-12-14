import { Text, View, inputModality, keyboardFrame, keymap, mount, signal } from "nsh";
import { Input } from "nsh/base";
import { Window } from "nsh/desktop";

function App() {
  const shortcuts = signal(0);
  const submits = signal(0);
  const focuses = signal(0);
  const blurs = signal(0);
  for (const key of ["mod+a", "backspace"]) {
    keymap.bind(key, () => shortcuts.set(shortcuts() + 1), { when: "always" });
  }
  return <View class="p-4 gap-2">
    <View testID="touch" class="h-10" onPress={() => {}}><Text>Touch</Text></View>
    <Input testID="field" class="h-10" onSubmit={() => submits.set(submits() + 1)}
      onFocus={() => focuses.set(focuses() + 1)} onBlur={() => blurs.set(blurs() + 1)} />
    <Text>{`Input: ${inputModality() ?? "none"}`}</Text>
    <Text>{`Height: ${keyboardFrame().height}`}</Text>
    <Text>{`Shortcuts: ${shortcuts()}`}</Text>
    <Text>{`Submits: ${submits()}`}</Text>
    <Text>{`Focus: ${focuses()} / ${blurs()}`}</Text>
  </View>;
}
mount(() => <Window id="main">{App}</Window>);
