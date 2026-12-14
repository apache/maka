// `nsh test examples/bench/StaticTs.tsx --trace`: 200 cards whose content
// never changes, each a static subtree the JSX compiler packs into one
// template (`nsh:rt`'s `template` / `clone`, `Op::CreateTemplate`).
import { mount, Text, View } from "nsh";
import { Window } from "nsh/desktop";

const cards = Array.from({ length: 200 }, (_, i) => i);

function Card() {
  return (
    <View style={{ flexDirection: "row", alignItems: "center", padding: 12, gap: 12, borderRadius: 8, backgroundColor: "#f4f4f5" }}>
      <View style={{ width: 32, height: 32, borderRadius: 16, backgroundColor: "#a1a1aa" }} />
      <View style={{ flex: 1, gap: 4 }}>
        <Text style={{ fontSize: 15, fontWeight: "600" }}>Static title</Text>
        <Text style={{ fontSize: 13, color: "#71717a" }}>A line of supporting text that does not change.</Text>
      </View>
      <Text style={{ fontSize: 12, color: "#71717a" }}>Badge</Text>
    </View>
  );
}

mount(() => (
  <Window id="main">
    {() => (
      <View style={{ padding: 16, gap: 8 }}>
        <Each of={cards}>{() => <Card />}</Each>
      </View>
    )}
  </Window>
));
