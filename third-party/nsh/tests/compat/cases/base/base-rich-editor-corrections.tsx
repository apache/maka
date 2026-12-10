// A case of the API's test suite (docs/dev/compatibility.md): a
// `RichEditor`'s `autoCorrect` and `autoCapitalize` are its typing input's,
// as an `Input`'s are, and an editor that sets neither leaves what is typed
// alone, as before the props. Its script reads both from the input each
// editor types with.
import { Text, View } from "nsh";
import { RichEditor, StarterKit, createRichEditor } from "nsh/base";

function App() {
  const prose = createRichEditor({ extensions: [StarterKit], content: "Prose" });
  const plain = createRichEditor({ extensions: [StarterKit], content: "Plain" });
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <RichEditor editor={prose} accessibilityLabel="CorrectedNotes" autoCorrect autoCapitalize="sentences" style={{ height: 120 }} />
      <RichEditor editor={plain} accessibilityLabel="UncorrectedNotes" style={{ height: 120 }} />
      <Text>Rendered</Text>
    </View>
  );
}

export default App;
