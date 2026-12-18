// An app that listens for storage changes made elsewhere and for links and
// address changes, as most apps do from the start.
import { mount, signal, Storage, Text, UrlScheme, View } from "nsh";
import { Window } from "nsh/desktop";

function App() {
  const count = signal(0);
  Storage.on("change", () => {});
  UrlScheme.on("open", () => {});
  UrlScheme.on("change", () => {});
  return (
    <View style={{ flex: 1 }}>
      <Text>{`Count: ${count()}`}</Text>
      <View onPress={() => count.set(count() + 1)}>
        <Text>Add</Text>
      </View>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
