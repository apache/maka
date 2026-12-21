import { mount, signal, Text, View } from "nsh";
import { Input } from "nsh/base";

function App() {
  const n = signal(0);
  return (
    <View style={{ padding: 20, gap: 8 }}>
      <Input testID="raw" onSubmit={() => n.set(n() + 1)} />
      <Text>{`raw=${n()}`}</Text>
    </View>
  );
}
mount(App);
