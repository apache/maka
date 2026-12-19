import { type InputRef, keymap, mount, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";

function App() {
  const esc = signal(0);
  const enter = signal(0);
  const modEnter = signal(0);
  const modK = signal(0);
  const submits = signal(0);
  const blurs = signal(0);
  const escKeys = signal(0);
  const composing = signal("");
  let field: InputRef | undefined;

  keymap.bind("escape", () => esc.set(esc() + 1), { when: "always" });
  keymap.bind("enter", () => enter.set(enter() + 1), { when: "always" });
  keymap.bind("mod+enter", () => modEnter.set(modEnter() + 1), { when: "always" });
  keymap.bind("mod+k", () => modK.set(modK() + 1));

  return (
    <View style={{ padding: 20, gap: 8 }}>
      <Input
        testID="field"
        ref={field}
        onSubmit={() => submits.set(submits() + 1)}
        onBlur={() => blurs.set(blurs() + 1)}
        onKeyPress={(e) => {
          if (e.key === "Escape") escKeys.set(escKeys() + 1);
        }}
        onCompositionChange={(e) => composing.set(e.text)}
      />
      <Button testID="commit" onPress={() => field?.commitComposition()}>
        Commit
      </Button>
      <Text>{`esc=${esc()}`}</Text>
      <Text>{`enter=${enter()}`}</Text>
      <Text>{`modEnter=${modEnter()}`}</Text>
      <Text>{`modK=${modK()}`}</Text>
      <Text>{`submits=${submits()}`}</Text>
      <Text>{`blurs=${blurs()}`}</Text>
      <Text>{`escKeys=${escKeys()}`}</Text>
      <Text>{`composing=[${composing()}]`}</Text>
    </View>
  );
}

mount(App);
