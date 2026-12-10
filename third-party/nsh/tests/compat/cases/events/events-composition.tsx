// A case of the API's test suite (docs/dev/compatibility.md): an input
// method's composition in an input (pinyin before a character is chosen),
// as `onCompositionChange` reports it: started, changed, ended. The handler
// shows what it gets as text, and the text the composition committed
// arrives through `onChange`; the app ends a composition itself
// (`commitComposition`). Its script checks each.
import { type InputRef, Text, View, signal } from "nsh";
import { Input } from "nsh/base";

function App() {
  const composition = signal("none");
  const text = signal("");
  const committed = signal("no");
  let field: InputRef | undefined;
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <Input
        testID="compose"
        ref={(r) => (field = r)}
        style={{ width: 300, height: 40 }}
        onChange={({ value }) => text.set(value)}
        onCompositionChange={(e) => composition.set(`${e.composing ? "composing" : "ended"} [${e.text}]`)}
      />
      <Text>Composition: {composition()}</Text>
      <Text>Committed: {text()}</Text>
      <Text
        testID="commit"
        onPress={() => {
          field!.commitComposition();
          committed.set("yes");
        }}
      >
        Commit composition: {committed()}
      </Text>
    </View>
  );
}

export default App;
