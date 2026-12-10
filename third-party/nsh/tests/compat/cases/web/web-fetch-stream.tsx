// A case of the API's test suite (docs/dev/compatibility.md): a response body
// read as it streams in, its lines joined across the chunks they arrive in.
// Without a network (the script's run) the request fails; nsh/test's routes
// answer it in parts (StubParts.test.tsx).
import { Text, View, signal } from "nsh";

export default function WebFetchStream() {
  const lines = signal<string[]>([]);
  const state = signal("reading");
  const stop = new AbortController();
  (async () => {
    const response = await fetch("https://stream.test/feed", { signal: stop.signal });
    const reader = response.body!.getReader();
    const decoder = new TextDecoder();
    let rest = "";
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      rest += decoder.decode(value, { stream: true });
      const complete = rest.split("\n");
      rest = complete.pop()!;
      lines.set([...lines(), ...complete]);
    }
    state.set("ended");
  })().catch((e: Error) => state.set(e.name === "AbortError" ? "aborted" : "failed"));
  return (
    <View>
      <Text>{`stream.lines=[${lines().join(",")}]`}</Text>
      <Text>{`stream.state=${state()}`}</Text>
      <View testID="stream-stop" onPress={() => stop.abort()} style={{ width: 40, height: 20 }} />
    </View>
  );
}
