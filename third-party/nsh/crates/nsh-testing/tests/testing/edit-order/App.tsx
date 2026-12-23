import { mount, signal, Text, View } from "nsh";
import { Input } from "nsh/base";

// A field that shows the order its edits' events come in: "text" for
// `onChange`, "selection" for `onSelectionChange`.
function App() {
  const events: string[] = [];
  const count = signal(0);
  const add = (event: string) => {
    events.push(event);
    count.set(events.length);
  };
  return (
    <View style={{ flex: 1 }}>
      <Input
        testID="field"
        onChange={() => add("text")}
        onSelectionChange={() => add("selection")}
        style={{ height: 40 }}
      />
      <Text>{`events: ${count() && events.join(",")}`}</Text>
    </View>
  );
}

mount(App);
