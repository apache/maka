// A case of the API's test suite (docs/dev/compatibility.md): `ShortcutInput`
// of `nsh/base`, an input that records a keyboard shortcut with no look of
// its own: a button for screen readers (`accessibilityLabel`), the
// shortcut the app owns (`value`) or its own (`defaultValue`) shown as
// menus show it, `placeholder` and `data-empty:` while it holds none,
// `disabled`, and the focus it records in (`onFocus`, `onBlur`).
import { Text, View, signal } from "nsh";
import { ShortcutInput } from "nsh/base";

function App() {
  const shortcut = signal("");
  const focused = signal("no");
  return (
    <View style={{ flex: 1, paddingTop: 20, gap: 4 }}>
      <ShortcutInput
        testID="shortcut"
        value={shortcut()}
        onChange={({ value }) => shortcut.set(value)}
        onFocus={() => focused.set("yes")}
        onBlur={() => focused.set("no")}
        placeholder="Record"
        accessibilityLabel="New Tab"
        class="h-[30px] data-empty:opacity-50"
      />
      <ShortcutInput testID="own" defaultValue="f5" disabled accessibilityLabel="Reload" />
      <Text>{`Shortcut [${shortcut()}]`}</Text>
      <Text>{`Focused ${focused()}`}</Text>
    </View>
  );
}

export default App;
