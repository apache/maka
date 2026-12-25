// A case of the API's test suite (docs/dev/compatibility.md): `nsh/extensions`
// in a run without extension packages (the compat runner): the list is empty,
// activating runs nothing and resolves with no results (the same promise each
// time), and runtime install/uninstall reject cleanly on hosts without an
// extension configuration. Its script checks them.
import { Text, View, signal } from "nsh";
import { Extensions } from "nsh/extensions";

function App() {
  const activated = signal("pending");
  const runtime = signal("pending");
  const api = { registerTool: () => {} };
  const first = Extensions.activate(api);
  first.then(
    (results) => activated.set(`${results.length} results, once ${Extensions.activate(api) === first}`),
    () => activated.set("rejected"),
  );
  Promise.all([
    Extensions.install("../bad").then(
      () => "unexpected",
      (e: unknown) => (e instanceof TypeError ? "type-error" : "other"),
    ),
    Extensions.uninstall("com.example.tools").then(
      () => "unexpected",
      (e: { code?: string }) => e?.code ?? "no-code",
    ),
  ]).then(([installErr, uninstallErr]) => runtime.set(`${installErr}, ${uninstallErr}`));
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <Text>{`Extensions: ${Extensions.list().length}`}</Text>
      <Text>{`Activated: ${activated()}`}</Text>
      <Text>{`Runtime: ${runtime()}`}</Text>
    </View>
  );
}

export default App;
