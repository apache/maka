// A case of the API's test suite (docs/dev/compatibility.md): `nsh`'s
// `inputModality()`, what the user last gave input with: `"keyboard"`,
// `"pointer"`, or `null` before any input. Its script checks it reads one
// of them, whichever the script's taps report.
import { inputModality, Text, View } from "nsh";

const MODALITIES = ["keyboard", "pointer", null];

function App() {
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <Text>{`Input modality: ${inputModality() ?? "none"}`}</Text>
      <Text>{`Known: ${MODALITIES.includes(inputModality())}`}</Text>
    </View>
  );
}

export default App;
