import { type Element, mount, signal, Text, View, type ViewRef } from "nsh";
import { Window } from "nsh/desktop";
import { Tab, Tabs } from "nsh/base";

// A tab the app keeps as it takes it away, and puts back later: it is no
// stop of its group meanwhile, and one again once back.
const refs = new Map<string, ViewRef>();
const shown = signal(true);
const other = signal(true);
const focused = signal("none");
let kept: Element | undefined;

function item(id: string, selected: boolean) {
  return (
    <View onFocusIn={() => focused.set(id)}>
      <Tab ref={(node) => refs.set(id, node)} selected={selected}>
        <Text>{`tab ${id}`}</Text>
      </Tab>
    </View>
  );
}

function App() {
  const button = (id: string, press: () => void) => (
    <View testID={id} onPress={press} style={{ height: 40 }}>
      <Text>{id}</Text>
    </View>
  );
  return (
    <View style={{ flex: 1 }}>
      {button("toggle", () => shown.set(!shown()))}
      {button("toggle-other", () => other.set(!other()))}
      {button("focus-kept", () => refs.get("kept")?.focus())}
      {button("focus-other", () => refs.get("other")?.focus())}
      <Tabs accessibilityLabel="Files">
        {other() ? item("other", false) : null}
        {shown() ? (kept ??= item("kept", true)) : null}
      </Tabs>
      <Text>{`Focused: ${focused()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
