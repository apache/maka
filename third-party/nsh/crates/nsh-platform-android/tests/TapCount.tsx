// Two views that list the `clickCount` of each press they get.
import { mount, signal, Text, View } from "nsh";

function App() {
  const a = signal<number[]>([]);
  const b = signal<number[]>([]);
  const box = { height: 80, margin: 8, backgroundColor: "#dde6ff" };
  return (
    <View style={{ flex: 1, paddingTop: 64, backgroundColor: "#ffffff" }}>
      <Text>{`a: ${a().join(",")}`}</Text>
      <Text>{`b: ${b().join(",")}`}</Text>
      <View testID="a" onPress={(e) => a.set([...a(), e.clickCount])} style={box} />
      <View testID="b" onPress={(e) => b.set([...b(), e.clickCount])} style={box} />
    </View>
  );
}

mount(App);
