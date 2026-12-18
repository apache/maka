// One platform transition reaches its target and logical ancestors once,
// in order, without notifying a sibling listener. Each carries the time the
// platform saw it (`timestamp`): the hold is the difference.
import { signal, Text, View } from "nsh";

export default function KeyboardEvents() {
  const route = signal<string[]>([]);
  const hear = (name: string) => route.update((items) => [...items, name]);
  const down = signal(0);
  const held = signal("none");
  const cancelled = signal("none");
  const composing = signal("none");
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <View onKeyDown={() => hear("outer-down")} onKeyUp={() => hear("outer-up")}>
        <View
          testID="keyboard-target"
          focusable
          style={{ height: 40 }}
          onKeyDown={(e) => {
            hear("target-down");
            down.set(e.timestamp);
            composing.set(String(e.isComposing));
          }}
          onKeyUp={(e) => {
            hear("target-up");
            held.set(`${e.timestamp - down()} ms`);
            cancelled.set(String(e.cancelled));
          }}
        />
        <View
          style={{ height: 40 }}
          onKeyDown={() => hear("sibling-down")}
          onKeyUp={() => hear("sibling-up")}
        />
      </View>
      <Text>{`Key route: ${route().join(" ") || "none"}`}</Text>
      <Text>{`Key held: ${held()}`}</Text>
      <Text>{`Key cancelled: ${cancelled()}`}</Text>
      <Text>{`Key composing: ${composing()}`}</Text>
    </View>
  );
}
