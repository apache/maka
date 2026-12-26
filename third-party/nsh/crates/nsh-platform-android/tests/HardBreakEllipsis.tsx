import { mount, Text, View } from "nsh";
type C = { id: string; s: string; r: string; w?: number; n?: number; maxW?: number; ls?: number };
const CASES: C[] = [
  { id: "cjk", s: "第一行中文\n第二行中文", r: "第一行中文…", w: 110 },
  { id: "dnl", s: "First\n\nThird", r: "First…", w: 180 },
  { id: "crlf", s: "Alpha beta\r\nGamma", r: "Alpha beta…", w: 170 },
  { id: "sp", s: "Alpha beta \nGamma", r: "Alpha beta…", w: 170 },
  { id: "n2", s: "Alpha beta\nGamma delta\nepsilon", r: "Alpha beta\nGamma delta…", w: 180, n: 2 },
  { id: "emoji", s: "👋👋👋\n\nThird", r: "👋👋👋…", w: 180 },
  { id: "tight", s: "Alpha beta\nGamma", r: "Alpha bet…", w: 95 },
  { id: "ls", s: "Alpha beta\n\nGamma", r: "Alpha beta…", w: 180, ls: 2 },
  { id: "af", s: "First\n\nThird", r: "First…" },
  { id: "aw", s: "Alpha beta\n\nGamma", r: "Alpha beta…" },
  { id: "ac", s: "第一行中文\n第二行中文", r: "第一行中文…" },
  { id: "rf", s: "First\n\nThird", r: "First…", maxW: 150 },
  { id: "rw", s: "Alpha beta\n\nGamma", r: "Alpha beta…", maxW: 160 },
  { id: "rc", s: "第一行中文\n第二行中文", r: "第一行中文…", maxW: 140 },
];
function App() {
  return (
    <View testID="root" style={{ flex: 1, paddingTop: 8, paddingLeft: 6, backgroundColor: "#ffffff" }}>
      {CASES.map((c) => {
        const n = c.n ?? 1, h = n * 24;
        const st = (s: string) => ({ width: c.w, maxWidth: c.maxW, fontSize: 18, lineHeight: 24, letterSpacing: c.ls ?? 0, color: "#111111", fontFamily: "sans-serif", numberOfLines: n, textOverflow: "ellipsis" as const });
        return (
          <View style={{ flexDirection: "row", height: h + 4, alignItems: "flex-start" }}>
            <View testID={"c_" + c.id} style={{ width: 186, height: h, alignItems: "flex-start" }}><Text style={st(c.s)}>{c.s}</Text></View>
            <View testID={"r_" + c.id} style={{ width: 186, height: h, alignItems: "flex-start" }}><Text style={st(c.r)}>{c.r}</Text></View>
          </View>
        );
      })}
    </View>
  );
}
mount(App);
