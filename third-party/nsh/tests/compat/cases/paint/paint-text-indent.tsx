// A case of the API's test suite (docs/dev/compatibility.md): `textIndent`
// starts each paragraph's first line that far in, so an indented text is
// that much wider, and the first line of a box too narrow for the text
// holds less of it. A `<Text>`'s frame is the text's own size.
import { Text, View } from "nsh";

function App() {
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <Text testID="indent" style={{ alignSelf: "flex-start", textIndent: 12 }}>
        Indented
      </Text>
      <Text testID="indent-em" style={{ alignSelf: "flex-start", fontSize: 20, textIndent: "1em" }}>
        Margined
      </Text>
      <Text testID="indent-wrap" style={{ width: 100, textIndent: 20 }}>
        Two words here
      </Text>
    </View>
  );
}

export default App;
