// An `Editor` beside an input, with its focus and blur counts, whether the
// software keyboard is up, and a button that flips `readOnly`.
import { Button, Editor, Input } from "nsh/base";
import { keyboardFrame, mount, signal, Text, View } from "nsh";

function App() {
  const readOnly = signal(false);
  const focus = signal(0);
  const blur = signal(0);
  return (
    <View style={{ flex: 1, paddingTop: 64, backgroundColor: "#ffffff" }}>
      <Text>{`focus:${focus()} blur:${blur()}`}</Text>
      <Text>{keyboardFrame().height > 0 ? "keyboard:up" : "keyboard:down"}</Text>
      <Text>{readOnly() ? "mode:read-only" : "mode:editable"}</Text>
      <Button testID="flip" onPress={() => readOnly.set(!readOnly())} style={{ padding: 8 }}>
        Flip
      </Button>
      <Input testID="field" placeholder="field" style={{ height: 40, margin: 4 }} />
      <Editor
        readOnly={readOnly()}
        value={"const x = 1;\nconst y = 2;\n"}
        language="ts"
        onFocus={() => focus.set(focus() + 1)}
        onBlur={() => blur.set(blur() + 1)}
        style={{ width: 240, height: 90 }}
      />
    </View>
  );
}

mount(App);
