import { mount, signal, Text, View, type ViewRef } from "nsh";
import { Window } from "nsh/desktop";
import { Button, Toolbar } from "nsh/base";

// A toolbar whose first button goes before it ever had the focus, its ref
// kept: the next one is the toolbar's stop, so the focus can come in.
const refs = new Map<string, ViewRef>();
const shown = signal(true);
const focused = signal("none");

function item(id: string) {
  return (
    <View onFocusIn={() => focused.set(id)}>
      <Button ref={(node) => refs.set(id, node)} onPress={() => {}}>
        <Text>{`button ${id}`}</Text>
      </Button>
    </View>
  );
}

function App() {
  return (
    <View style={{ flex: 1 }}>
      <View testID="hide" onPress={() => shown.set(false)} style={{ height: 40 }}>
        <Text>Hide</Text>
      </View>
      <View testID="focus" onPress={() => refs.get("second")?.focus()} style={{ height: 40 }}>
        <Text>Focus</Text>
      </View>
      <Toolbar>
        {shown() ? item("first") : null}
        {item("second")}
      </Toolbar>
      <Text>{`Focused: ${focused()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
