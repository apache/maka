// Views that say what a mouse over them does: entering, moving over, leaving. `a` holds `inner`:
// a pointer moving into it is still over `a`, which hears no leave. `inner` sits at the bottom, off `a`'s middle.
import { mount, signal, Text, View } from "nsh";

const said = signal<string[]>([]);
const say = (line: string) => said.set([...said(), line]);

function Target(props: { name: string; children?: unknown }) {
  const moves = signal(0);
  return (
    <View
      testID={props.name}
      onMouseEnter={() => say(`${props.name} entered`)}
      onMouseLeave={() => say(`${props.name} left`)}
      onMouseMove={() => moves.set(moves() + 1)}
      style={{ height: 200, padding: 20, backgroundColor: "#e5e7eb" }}
    >
      <Text>{`${props.name} moves ${moves() > 0 ? "some" : "none"}`}</Text>
      {props.children}
    </View>
  );
}

mount(() => (
  <View style={{ flex: 1, paddingTop: 40, gap: 12 }}>
    <Target name="a">
      <View testID="inner" onMouseEnter={() => say("inner entered")} onMouseLeave={() => say("inner left")} style={{ height: 40, marginTop: "auto", backgroundColor: "#cbd5e1" }} />
    </Target>
    <Target name="b" />
    <Text>{said().join(", ")}</Text>
  </View>
));
