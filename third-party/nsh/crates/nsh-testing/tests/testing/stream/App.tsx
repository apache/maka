import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

/** Reads a feed of JSON lines as its body streams in, joining a line split across reads. */
function App() {
  const lines = signal<number[]>([]);
  const state = signal("reading");
  const stop = new AbortController();
  (async () => {
    const response = await fetch("https://api.test/feed", { signal: stop.signal });
    const reader = response.body!.getReader();
    const decoder = new TextDecoder();
    let rest = "";
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      rest += decoder.decode(value, { stream: true });
      const complete = rest.split("\n");
      rest = complete.pop()!;
      lines.set([...lines(), ...complete.map((line) => JSON.parse(line).n as number)]);
    }
    state.set("ended");
  })().catch((e: Error) => state.set(e.name === "AbortError" ? "aborted" : `failed ${e.message}`));
  return (
    <View style={{ flex: 1 }}>
      <Text>{`Lines: ${lines().join(",")}`}</Text>
      <Text>{`Stream: ${state()}`}</Text>
      <View onPress={() => stop.abort()}>
        <Text>Stop</Text>
      </View>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
