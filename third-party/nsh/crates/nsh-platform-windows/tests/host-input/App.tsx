// An input that submits on Enter and a row that reads the modifier keys of
// its press. `Input.test.tsx` runs it on the Windows host.
import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Input } from "nsh/base";

function App() {
  const value = signal("");
  const composing = signal("");
  const submitted = signal("none");
  const pressed = signal("none");
  return (
    <View style={{ padding: 16, gap: 8 }}>
      <Input
        testID="field"
        value={value()}
        submitBehavior="submit"
        onChange={({ value: v }) => value.set(v)}
        onCompositionChange={(e) => composing.set(e.text)}
        onSubmit={() => submitted.set(value())}
        style={{ width: 300 }}
      />
      <Text>{`Value [${value()}]`}</Text>
      <Text>{`Composing [${composing()}]`}</Text>
      <Text>{`Submitted [${submitted()}]`}</Text>
      <View
        testID="row"
        onPress={(e) => {
          const m = e?.modifiers;
          pressed.set(m ? `control=${m.control} shift=${m.shift} alt=${m.alt}` : "no modifiers");
        }}
        style={{ padding: 8, backgroundColor: "#ddd" }}
      >
        <Text>Row</Text>
      </View>
      <Text>{`Pressed [${pressed()}]`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
