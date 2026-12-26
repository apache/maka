import { mount, signal, Text, View } from "nsh";
import { Input } from "nsh/base";

function App() {
  const selected = signal("");
  return (
    <View style={{ flex: 1, backgroundColor: "#ffffff", padding: 16, paddingTop: 60, gap: 16 }}>
      {/* The test's long press goes to views that listen to touches. */}
      <View testID="area" selectable onTouchStart={() => {}} onSelectionChange={({ text }) => selected.set(text)}>
        <Text testID="first">First</Text>
        <Text testID="second">Second</Text>
      </View>
      <View testID="single" onTouchStart={() => {}} style={{ alignSelf: "flex-start" }}>
        <Text style={{ userSelect: "text" }}>Copy this sentence</Text>
      </View>
      <Input testID="input" multiline style={{ height: 80 }} />
      <Text>{`Selected: ${selected().replaceAll("\n", " / ")}`}</Text>
    </View>
  );
}

mount(App);
