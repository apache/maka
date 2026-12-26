// A case of the API's test suite (docs/dev/compatibility.md): a focusable
// view listening with `onTextInput` receives directly typed characters.
// Real IME composition needs a live input method, which the script runner
// has none of; backend unit tests drive composition and cancellation.
import { signal, Text, View } from "nsh";

function App() {
  const committed = signal("");
  return (
    <View style={{ flex: 1, paddingTop: 64, paddingLeft: 20 }}>
      <View
        testID="ime-view"
        focusable
        role="textbox"
        accessibilityLabel="IME view"
        onTextInput={(e) => committed.update((s) => s + e.text)}
        style={{ width: 200, height: 60 }}
      >
        <Text>IME view</Text>
      </View>
      <Text>{`Committed: ${committed()}`}</Text>
    </View>
  );
}

export default App;
