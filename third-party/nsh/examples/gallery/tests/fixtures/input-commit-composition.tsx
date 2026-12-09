import { type InputRef, mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Button, Input } from "nsh/base";

// A chat composer: Send sends the text and empties the composer, ending
// what an input method composes in it, which may never end by itself.
function App() {
  const text = signal("");
  const composing = signal("");
  const sent = signal<string[]>([]);
  let composer: InputRef | undefined;
  const send = () => {
    sent.set([...sent(), text()]);
    text.set("");
    composer?.commitComposition();
  };
  return (
    <View class="flex-1 bg-background" style={{ padding: 12, gap: 8 }}>
      <Input
        testID="composer"
        ref={composer}
        class="text-foreground border-border"
        value={text()}
        onChange={({ value }) => text.set(value)}
        onCompositionChange={(e) => composing.set(e.text)}
        style={{ padding: 8, fontSize: 15, borderWidth: 1, borderRadius: 12 }}
      />
      <View style={{ flexDirection: "row", gap: 8 }}>
        <Button onPress={send}>Send</Button>
        <Button onPress={() => composer?.commitComposition()}>Commit</Button>
      </View>
      <Text class="text-foreground">{`Composing [${composing()}]`}</Text>
      <Text class="text-foreground">{`Value [${text()}]`}</Text>
      <Text class="text-foreground">{`Sent [${sent().join("|")}]`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
