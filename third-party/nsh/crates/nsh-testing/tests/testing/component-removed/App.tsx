import { cleanup, mount, signal, Text, View, type ViewRef } from "nsh";
import { Window } from "nsh/desktop";
import { Tab, Tabs } from "nsh/base";

// A strip of closable tabs whose refs the app keeps, closed ones too. As
// the tab with the focus closes, the app gives the focus to the one it
// selects instead: only the group's stop takes it, so the closed tab must
// have left the group, whoever still holds its ref.
const refs = new Map<string, ViewRef>();
const ids = signal(["a", "b", "c"]);
const selected = signal("b");
const focused = signal("none");

function Closable(props: { id: string }) {
  cleanup(() => {
    setTimeout(() => refs.get(selected())?.focus(), 0);
  });
  return (
    <View onFocusIn={() => focused.set(props.id)}>
      <Tab
        testID={props.id}
        ref={(node) => refs.set(props.id, node)}
        selected={selected() === props.id}
      >
        <Text>{`tab ${props.id}`}</Text>
      </Tab>
    </View>
  );
}

function App() {
  return (
    <View style={{ flex: 1 }}>
      <View testID="start" onPress={() => refs.get("b")?.focus()} style={{ height: 40 }}>
        <Text>Start</Text>
      </View>
      <View
        testID="close"
        onPress={() => {
          const at = ids().indexOf(selected());
          const left = ids().filter((id) => id !== selected());
          selected.set(left[Math.min(at, left.length - 1)]);
          ids.set(left);
        }}
        style={{ height: 40 }}
      >
        <Text>Close</Text>
      </View>
      <Tabs accessibilityLabel="Files">
        <Each of={ids()}>{(id) => <Closable id={id()} />}</Each>
      </Tabs>
      <Text>{`Focused: ${focused()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
