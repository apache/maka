// A case of the API's test suite (docs/dev/compatibility.md): `nsh/extensions`
// in a run without extension packages (the compat runner): the list is empty,
// and activating runs nothing and resolves with no results, the same promise
// each time. Its script checks them.
import { Text, View, signal } from "nsh";
import { Extensions } from "nsh/extensions";

function App() {
  const activated = signal("pending");
  const api = { registerTool: () => {} };
  const first = Extensions.activate(api);
  first.then(
    (results) => activated.set(`${results.length} results, once ${Extensions.activate(api) === first}`),
    () => activated.set("rejected"),
  );
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <Text>{`Extensions: ${Extensions.list().length}`}</Text>
      <Text>{`Activated: ${activated()}`}</Text>
    </View>
  );
}

export default App;
