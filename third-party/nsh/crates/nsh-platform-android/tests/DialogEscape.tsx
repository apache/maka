// A keyboard's Escape in dialogs, each a window of its own (`dialog-escape.test.tsx`).
import { keymap, mount, signal, Text, View } from "nsh";
import { Dialog } from "nsh/base";

function App() {
  const outer = signal(true);
  const inner = signal(false);
  const bound = signal(false);
  const log = signal<string[]>([]);
  const note = (event: string) => log.set([...log(), event]);
  keymap.bind("shift+escape", () => note("shortcut"));
  const button = (name: string, onPress: () => void) => (
    <View role="button" accessibilityLabel={name} onPress={onPress} style={{ height: 40 }}>
      <Text>{name}</Text>
    </View>
  );
  return (
    <View style={{ flex: 1, padding: 24 }}>
      <Text>{`Log: ${log().join(", ")}`}</Text>
      <Dialog
        open={outer()}
        animation="none"
        onOpenChange={({ open, reason }) => {
          note(`outer ${reason}`);
          outer.set(open);
        }}
      >
        <View style={{ width: 280, height: 280, backgroundColor: "white" }}>
          <Text>Outer</Text>
          {button("Open inner", () => inner.set(true))}
          {button("Keep open", () => bound.set(true))}
        </View>
      </Dialog>
      <Dialog
        open={inner()}
        animation="none"
        closeOnEscape={!bound()}
        onCancel={() => note("inner cancel")}
        onOpenChange={({ open }) => inner.set(open)}
      >
        <View style={{ width: 200, height: 120, backgroundColor: "white" }}>
          <Text>Inner</Text>
        </View>
      </Dialog>
    </View>
  );
}

mount(() => <App />);
