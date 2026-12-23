import { Input } from "nsh/base";
import { mount, signal, Text, View } from "nsh";

/** Inputs under hints that take no touches (#6144): a `Text` with
 * `pointerEvents: "none"` in its own style, one with `box-none`, and the same
 * `Text` inside a `View` with `pointerEvents: "none"`. A tap on each hint
 * focuses the input under it. A `Text` that takes touches (auto) keeps
 * them, as a box does. */
function App() {
  const log = signal<string[]>([]);
  const note = (event: string) => log.set([...log(), event]);
  const field = { height: 46, fontSize: 16 };
  const box = { height: 48, marginTop: 16, borderWidth: 1, borderColor: "#999999", paddingLeft: 12, paddingRight: 12 };
  const hint = { position: "absolute", left: 12, right: 12, top: 13, fontSize: 16, color: "#999999" } as const;
  return (
    <View style={{ flex: 1, padding: 24, paddingTop: 64, backgroundColor: "#ffffff" }}>
      <Text>{`log:${log().join(",")}`}</Text>
      <View style={box}>
        <Input testID="none" style={field} onFocus={() => note("none")} />
        <Text testID="none-hint" style={{ ...hint, pointerEvents: "none" }}>Tap here</Text>
      </View>
      <View style={box}>
        <Input testID="box-none" style={field} onFocus={() => note("box-none")} />
        <Text testID="box-none-hint" style={{ ...hint, pointerEvents: "box-none" }}>Tap here</Text>
      </View>
      <View style={box}>
        <Input testID="wrapped" style={field} onFocus={() => note("wrapped")} />
        <View style={{ ...hint, pointerEvents: "none" }}>
          <Text testID="wrapped-hint" style={{ fontSize: 16, color: "#999999" }}>Tap here</Text>
        </View>
      </View>
      <View style={box}>
        <Input testID="auto" style={field} onFocus={() => note("auto")} />
        <Text testID="auto-hint" style={hint}>Tap here</Text>
      </View>
    </View>
  );
}

mount(() => <App />);
