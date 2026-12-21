// A case of the API's test suite (docs/dev/compatibility.md): `DiffView`
// of `nsh/base` reports the lines of each side in its viewport
// (`onVisibleRangeChange`), as runs of consecutive lines, once laid out
// and again when a scroll changes them; the ref gives the same
// (`visibleRange`).
import { Text, View, signal } from "nsh";
import { DiffView, type DiffViewRef, type DiffVisibleLines, type DiffVisibleRange } from "nsh/base";

const LINES = Array.from({ length: 30 }, (_, i) => `line ${i + 1}`);
const OLD = `${LINES.join("\n")}\n`;
const NEW = `${LINES.map((l, i) => (i === 4 || i === 24 ? `${l} changed` : l)).join("\n")}\n`;

const runs = (list: DiffVisibleLines[]) => list.map(r => `${r.start}-${r.end}`).join(" ");
const show = (r: DiffVisibleRange) => `old ${runs(r.old)} new ${runs(r.new)}`;

export default function BaseDiffVisibleRange() {
  let diff!: DiffViewRef;
  const visible = signal("none");
  const read = signal("none");
  return (
    <View style={{ paddingTop: 20 }}>
      <View style={{ width: 390, height: 100 }}>
        <DiffView
          ref={r => (diff = r)}
          oldValue={OLD}
          newValue={NEW}
          expandAll
          onVisibleRangeChange={({ visibleRange }) => visible.set(show(visibleRange))}
          style={{ flex: 1 }}
        />
      </View>
      <Text>{() => `Visible: ${visible()}`}</Text>
      <Text>{() => `Read: ${read()}`}</Text>
      <View testID="scroll-down" style={{ height: 20 }} onPress={() => diff.setScrollOffset({ x: 0, y: 470 })} />
      <View
        testID="read-visible"
        style={{ height: 20 }}
        onPress={async () => read.set(show(await diff.visibleRange()))}
      />
    </View>
  );
}
