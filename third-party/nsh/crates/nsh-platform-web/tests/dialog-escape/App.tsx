// A dialog with a focused field (`App.test.tsx`).
import { mount, signal, Text, View } from "nsh";
import { Dialog, Input } from "nsh/base";

function App() {
  const open = signal(false);
  const focused = signal(false);
  return (
    <View style={{ flex: 1, padding: 16, gap: 8 }}>
      <Text>{`Form: open=${open()} focused=${focused()}`}</Text>
      <View role="button" accessibilityLabel="Open form" onPress={() => open.set(true)} style={{ height: 32 }}>
        <Text>Open form</Text>
      </View>
      <Dialog open={open()} animation="none" onOpenChange={(e) => open.set(e.open)}>
        <View style={{ width: 240, padding: 12 }}>
          <Input
            testID="form-input"
            autoFocus
            onFocus={() => focused.set(true)}
            onBlur={() => focused.set(false)}
            style={{ height: 36 }}
          />
        </View>
      </Dialog>
    </View>
  );
}

mount(App);
