import { keyboardFrame, keymap, mount, signal, Text, View, type ViewRef } from "nsh";
import { ContextMenu, MenuButton } from "nsh/base";

const ITEMS = [
  { id: "name", label: "By name" },
  { id: "date", label: "By date" },
];

function App() {
  const focused = signal(false);
  const last = signal("none");
  const shortcuts = signal(0);
  let stop: ViewRef | undefined;
  keymap.bind("k", () => shortcuts.set(shortcuts() + 1));
  return (
    <View style={{ flex: 1, padding: 24, paddingTop: 80, gap: 16 }}>
      <Text>{keyboardFrame().height > 0 ? "keyboard: up" : "keyboard: down"}</Text>
      <Text>{`last: ${last()}, focused: ${focused()}, shortcuts: ${shortcuts()}`}</Text>
      <View
        testID="stop"
        role="button"
        ref={(r) => (stop = r)}
        onPress={() => stop?.focus()}
        onFocus={() => focused.set(true)}
        onBlur={() => focused.set(false)}
        style={{ height: 44, justifyContent: "center" }}
      >
        <Text>Stop</Text>
      </View>
      <MenuButton accessibilityLabel="Arrange" items={ITEMS} onSelect={({ id }) => last.set(id)} style={{ alignSelf: "flex-start", padding: 12 }}>
        <Text>Arrange</Text>
      </MenuButton>
      <ContextMenu
        items={ITEMS}
        onSelect={({ id }) => last.set(id)}
        trigger={
          <View testID="held" style={{ height: 60, justifyContent: "center" }}>
            <Text>Hold</Text>
          </View>
        }
      />
    </View>
  );
}

mount(App);
