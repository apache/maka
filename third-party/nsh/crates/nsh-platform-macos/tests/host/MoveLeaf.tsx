// A text shown as a leaf layer (#2066) moved between two plain views that
// both stay: each press takes it out of one and puts it in the other.
import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

function App() {
  const side = signal<"a" | "b">("a");
  // One node, never made again: no `testID`, or it would not be a leaf.
  const moved = <Text>moved</Text>;
  return (
    <View style={{ flex: 1, padding: 20, gap: 12 }}>
      <View style={{ height: 24 }}>{() => (side() === "a" ? moved : null)}</View>
      <View style={{ height: 24 }}>{() => (side() === "b" ? moved : null)}</View>
      <View
        testID="swap"
        style={{ width: 80, height: 24 }}
        onPress={() => side.set(side() === "a" ? "b" : "a")}
      >
        <Text>{`side=${side()}`}</Text>
      </View>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
