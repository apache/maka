// A shortcut leaves `focus-visible:` as the input before it decided
// (focus-visible-shortcut.test.tsx, #5639): selecting text with the mouse
// moves the focus to a toolbar's first action, as a selection toolbar
// does, and Cmd+C (Ctrl+C elsewhere) then copies without that action's
// ring, with or without the app binding shortcuts of its own. "Bind
// shortcuts" binds `mod+k`, which moves the focus to the action too;
// "Focus the quote" moves it with a press where text is not selectable by
// dragging (headless runs).
import { inputModality, keymap, mount, signal, Text, View, type ViewRef } from "nsh";
import { Window } from "nsh/desktop";

let quote: ViewRef | undefined;

function App() {
  const bound = signal(false);
  return (
    <View style={{ flex: 1, padding: 20, gap: 10, alignItems: "flex-start" }}>
      <View
        role="button"
        onPress={() => {
          if (bound()) return;
          keymap.bind("mod+k", () => quote?.focus());
          bound.set(true);
        }}
        style={{ padding: 8 }}
      >
        <Text>{bound() ? "Shortcuts bound" : "Bind shortcuts"}</Text>
      </View>
      <View role="button" onPress={() => quote?.focus()} style={{ padding: 8 }}>
        <Text>Focus the quote</Text>
      </View>
      <View selectable onSelectionChange={({ text }) => text && quote?.focus()}>
        <Text style={{ userSelect: "text", fontSize: 18 }}>Drag across these words to select them</Text>
      </View>
      <View ref={(r) => (quote = r)} role="button" class="group" onPress={() => {}} style={{ padding: 8 }}>
        <Text>Quote</Text>
        <Text class="hidden group-focus:flex">quote focused</Text>
        <Text class="hidden group-focus-visible:flex">quote ring</Text>
      </View>
      <View role="button" class="group" onPress={() => {}} style={{ padding: 8 }}>
        <Text>Other</Text>
        <Text class="hidden group-focus-visible:flex">other ring</Text>
      </View>
      <Text>{`Modality [${inputModality() ?? "none"}]`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
