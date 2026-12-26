import { mount, signal, Text, View } from "nsh";
import { Input } from "nsh/base";

function App() {
  const n = signal(0);
  const events: string[] = [];
  const count = signal(0);
  const record = (event: string) => {
    events.push(event);
    count.set(events.length);
  };
  return (
    <View style={{ padding: 20, gap: 8 }}>
      <Input
        testID="raw"
        onFocus={() => record("focus")}
        onBlur={() => record("blur")}
        onChange={({ value }) => record(`change:${value}`)}
        onSelectionChange={({ start, end }) => record(`sel:${start}-${end}`)}
        onCompositionChange={({ composing, text }) =>
          record(composing ? `comp:${text}` : "comp:end")
        }
        onKeyPress={({ key }) => record(`key:${key}`)}
        onSubmit={({ text }) => {
          record(`submit:${text}`);
          n.set(n() + 1);
        }}
      />
      <Text>{`raw=${n()}`}</Text>
      <Text testID="log">{`events=${count() ? events.join(",") : ""}`}</Text>
    </View>
  );
}
mount(App);
