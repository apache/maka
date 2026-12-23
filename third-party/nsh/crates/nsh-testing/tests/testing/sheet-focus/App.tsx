import { mount, signal, Text, View } from "nsh";
import { Dialog, Sheet } from "nsh/base";

// #6398: a sheet opened from TSX gives the keyboard focus to the first
// control in its panel, as a dialog with the same content does.
function App() {
  const sheet = signal(false);
  const dialog = signal(false);
  const log = signal("log");
  const note = (s: string) => log.set(log() + " " + s);
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <Text>{() => log()}</Text>
      <View testID="open" focusable onFocus={() => note("open")} onPress={() => sheet.set(true)} style={{ height: 40 }}>
        <Text>Open sheet</Text>
      </View>
      <View testID="openDialog" focusable onPress={() => dialog.set(true)} style={{ height: 40 }}>
        <Text>Open dialog</Text>
      </View>
      <Sheet open={sheet()} accessibilityLabel="Settings" onOpenChange={({ open: next }) => sheet.set(next)}>
        <View style={{ height: 200 }}>
          <View testID="first" focusable onFocus={() => note("first")} style={{ height: 44 }}>
            <Text>first</Text>
          </View>
        </View>
      </Sheet>
      <Dialog open={dialog()} onOpenChange={({ open: next }) => dialog.set(next)}>
        <View testID="inDialog" focusable onFocus={() => note("dialog")} style={{ height: 44 }}>
          <Text>in dialog</Text>
        </View>
      </Dialog>
    </View>
  );
}

mount(App);
