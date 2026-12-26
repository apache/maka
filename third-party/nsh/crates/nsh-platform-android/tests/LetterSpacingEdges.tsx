import { mount, signal, Text, View } from "nsh";
const B = { fontSize: 16, color: "#111111", height: 26, width: 190 } as const;
const items: [string, string, number, object][] = [
  ["p0", "Hello world", 30, {}], ["p3", "Hello world", 68, { letterSpacing: 3 }],
  ["k0", "汉", 106, {}], ["k3", "汉", 144, { letterSpacing: 3 }],
  ["m0", "😀", 182, {}], ["m3", "😀", 220, { letterSpacing: 3 }],
  ["rtl0", "שלום עולם", 258, { direction: "rtl", textAlign: "right" }], ["rtl3", "שלום עולם", 296, { direction: "rtl", textAlign: "right", letterSpacing: 3 }],
  ["c0", "Alpha beta", 334, { textAlign: "center" }], ["c3", "Alpha beta", 372, { textAlign: "center", letterSpacing: 3 }],
  ["r0", "Alpha beta", 410, { textAlign: "right" }], ["r3", "Alpha beta", 448, { textAlign: "right", letterSpacing: 3 }],
  ["ell0", "Alpha beta gamma delta", 486, { width: 120, numberOfLines: 1, textOverflow: "ellipsis" }], ["ell3", "Alpha beta gamma delta", 524, { width: 120, numberOfLines: 1, textOverflow: "ellipsis", letterSpacing: 3 }],
];
function App() {
  const t = signal(0);
  return (
    <View testID="root" style={{ position: "absolute", left: 0, top: 0, right: 0, bottom: 0, backgroundColor: "#ffffff" }}>
      {items.map(([id, s, top, extra]) => <Text testID={id} style={{ ...B, position: "absolute", left: 40, top, ...extra }}>{s}</Text>)}
      <Text testID="part" style={{ ...B, position: "absolute", left: 40, top: 562 }}>{"Hello "}<Text style={{ letterSpacing: 3 }}>{"world"}</Text></Text>
      <Text testID="tog" style={{ ...B, position: "absolute", left: 40, top: 600, letterSpacing: t() ? 3 : 0 }}>{"Hello world"}</Text>
      <View testID="togBtn" onPress={() => t.set(t() ? 0 : 1)} style={{ position: "absolute", left: 250, top: 592, width: 70, height: 42, backgroundColor: "#dddddd" }} />
      <View selectable onTouchStart={() => {}} style={{ position: "absolute", left: 40, top: 656, width: 64 }}><Text testID="sel0" style={{ ...B, selectionColor: "#2255ee", width: 64 }}>{"alpha beta"}</Text></View>
      <View selectable onTouchStart={() => {}} style={{ position: "absolute", left: 40, top: 696, width: 64 }}><Text testID="sel3" style={{ ...B, selectionColor: "#2255ee", width: 64, letterSpacing: 3 }}>{"alpha beta"}</Text></View>
    </View>
  );
}
mount(App);
