// SVG Path2D recording and decoding, with paths retained or made per use.
// echo 'for (let i = 0; i < 25; i++) await app.press("id:reuse");' |
//   nsh test examples/bench/CanvasPaths.tsx --trace
// Compare `event js` after five warmups; `fresh` includes construction,
// `construct` only constructs and replaces paths. Redirect the full trace:
// it prints every path operation. Change SEGMENTS to 4 for a small path.
import { Canvas, Path2D, Text, View, mount, signal } from "nsh";
import { Window } from "nsh/desktop";

const SEGMENTS = 128;
const USES = 64;
const CONSTRUCTS = 256;
const data =
  "M0 0 " +
  Array.from({ length: SEGMENTS }, (_, i) => `L${i % 16} ${(i * 7) % 16}`).join(" ") +
  " Z";

function App() {
  const tick = signal(0);
  let path = new Path2D(data);
  let fresh = false;
  const redraw = (create: boolean) => {
    fresh = create;
    tick.update((n) => n + 1);
  };
  const construct = () => {
    // Keep one path alive, including the cost of replacing the others.
    for (let i = 0; i < CONSTRUCTS; i++) path = new Path2D(data);
  };
  return (
    <View style={{ padding: 16, gap: 8 }}>
      <View testID="reuse" style={{ width: 200, height: 32 }} onPress={() => redraw(false)}>
        <Text>Reuse path</Text>
      </View>
      <View testID="fresh" style={{ width: 200, height: 32 }} onPress={() => redraw(true)}>
        <Text>Construct and draw</Text>
      </View>
      <View testID="construct" style={{ width: 200, height: 32 }} onPress={construct}>
        <Text>Construct only</Text>
      </View>
      <Canvas
        style={{ width: 32, height: 32 }}
        draw={(cx) => {
          // Differ at the first operation: no unchanged-drawing shortcut or
          // long equality walk through all paths before finding a change.
          cx.globalAlpha = tick() % 2 ? 0.99 : 1;
          for (let i = 0; i < USES; i++) cx.stroke(fresh ? new Path2D(data) : path);
        }}
      />
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
