// A case of the API's test suite (docs/dev/compatibility.md): a `Dialog` of
// `nsh/base` run as on macOS (`platform macos`), where a dialog opening
// gives the keyboard focus to its first control unless `autoFocus` is
// false: then no control of it has the focus, so the Return that opened it,
// pressed again, confirms nothing, until Tab moves the focus in.
import { Text, View, signal } from "nsh";
import { Dialog } from "nsh/base";

function App() {
  const open = signal(false);
  const confirms = signal(0);
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <Text>{`Confirms: ${confirms()}`}</Text>
      <View testID="open" onPress={() => open.set(true)} style={{ height: 40 }}>
        <Text>Open dialog</Text>
      </View>
      <Dialog open={open()} autoFocus={false} onOpenChange={({ open: next }) => open.set(next)}>
        <View
          testID="confirm"
          onPress={() => {
            confirms.set(confirms() + 1);
            open.set(false);
          }}
          style={{ height: 40 }}
        >
          <Text>Confirm dialog</Text>
        </View>
      </Dialog>
    </View>
  );
}

export default App;
