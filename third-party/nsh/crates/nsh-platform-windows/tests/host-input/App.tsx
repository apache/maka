// An input that submits on Enter and a row that reads the modifier keys of
// its press. `Input.test.tsx` runs it on the Windows host.
import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Input } from "nsh/base";

function App() {
  const value = signal("");
  const composing = signal("");
  const submitted = signal("none");
  const limited = signal("");
  const limitedComposing = signal("");
  const limitedArea = signal("");
  const limitedAreaComposing = signal("");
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
      <Input
        testID="limited"
        value={limited()}
        maxLength={3}
        submitBehavior="submit"
        onChange={({ value: v }) => limited.set(v)}
        onCompositionChange={(e) => limitedComposing.set(e.text)}
        style={{ width: 300 }}
      />
      <Text>{`Limited Value [${limited()}]`}</Text>
      <Text>{`Limited Composing [${limitedComposing()}]`}</Text>
      <Input
        testID="limited-area"
        value={limitedArea()}
        maxLength={3}
        multiline
        onChange={({ value: v }) => limitedArea.set(v)}
        onCompositionChange={(e) => limitedAreaComposing.set(e.text)}
        style={{ width: 300, height: 60 }}
      />
      <Text>{`Limited Area Value [${limitedArea()}]`}</Text>
      <Text>{`Limited Area Composing [${limitedAreaComposing()}]`}</Text>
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
