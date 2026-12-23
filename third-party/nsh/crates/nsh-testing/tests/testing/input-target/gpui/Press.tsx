import { mount, signal, Text, View } from "nsh";

const counts = signal<number[]>([]);

function App() {
  return <View class="flex-1">
    <View
      testID="pad"
      class="w-40 h-40 bg-gray-600"
      onPress={() => {}}
      onPressDown={e => counts.set([...counts(), e.clickCount])}
    />
    <Text>{`clicks: ${counts().join(" ")}`}</Text>
  </View>;
}

mount(App);
