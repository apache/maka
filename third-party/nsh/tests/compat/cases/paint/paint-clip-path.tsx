// A case of the API's test suite (docs/dev/compatibility.md): a view
// clipped to a shape (`clipPath`, CSS's `clip-path`) as the platform
// receives it: `inset()` with one to four edges, lengths, percentages and
// `calc()`, corners after `round`; `polygon()` with and without a fill rule;
// `none`, a change the app makes, and its transition by name.
import { Text, View, signal } from "nsh";

function PaintClipPath() {
  const open = signal(false);
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <Text>Clip path</Text>
      <View testID="open" onPress={() => open.set(true)}>
        <Text>Open</Text>
      </View>
      <View testID="one" style={{ width: 40, height: 40, clipPath: "inset(4px)" }} />
      <View testID="two" style={{ width: 40, height: 40, clipPath: "inset(10% 2px)" }} />
      <View testID="four" style={{ width: 40, height: 40, clipPath: "inset(1px 2px 3px 4px round 6px)" }} />
      <View testID="corners" style={{ width: 40, height: 40, clipPath: "inset(0 round 2px 4px 6px 8px)" }} />
      <View testID="calc" style={{ width: 40, height: 40, clipPath: "inset(calc(50% - 8px) 0 0)" }} />
      <View testID="polygon" style={{ width: 40, height: 40, clipPath: "polygon(0 0, calc(100% - 12px) 0, 100% 12px, 100% 100%, 0 100%)" }} />
      <View testID="evenodd" style={{ width: 40, height: 40, clipPath: "polygon(evenodd, 0 0, 100% 0, 50% 1rem)" }} />
      <View testID="none" style={{ width: 40, height: 40, clipPath: "none" }} />
      <View testID="unclipped" style={{ width: 40, height: 40 }} />
      <View
        testID="panel"
        style={{
          width: 40,
          height: 40,
          clipPath: open() ? "inset(0 round 12px)" : "inset(0 0 100% 100% round 12px)",
          transitionProperty: "clip-path",
          transitionDuration: 420,
        }}
      />
    </View>
  );
}

export default PaintClipPath;
