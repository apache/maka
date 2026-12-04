// A selectable view holding a scroll view and, below it, an input: the
// scroll view's texts past its viewport lie, clipped, under the input
// (#3776).
import { mount, Scroll, signal, Text, View } from "nsh";
import { Input } from "nsh/base";

function App() {
  const selected = signal("");
  const lines = Array.from({ length: 30 }, (_, i) => `Hidden line ${i + 1}`);
  return (
    <View style={{ flex: 1, padding: 16, paddingTop: 120 }}>
      <View
        selectable
        style={{ width: 300 }}
        onSelectionChange={({ text }) => selected.set(text)}
      >
        <Text>Shown above the scroll</Text>
        <Scroll style={{ height: 60, flexGrow: 0, flexShrink: 0 }}>
          {lines.map((line) => (
            <Text>{line}</Text>
          ))}
        </Scroll>
        <Input testID="field" style={{ height: 80, width: 300 }} />
      </View>
      <Text>{`selected:${selected()}`}</Text>
    </View>
  );
}

mount(App);
