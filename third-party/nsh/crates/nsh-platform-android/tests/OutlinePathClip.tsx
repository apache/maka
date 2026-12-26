import { Input } from "nsh/base";
import { Canvas, mount, ShaderEffect, signal, Text, View } from "nsh";

const O = { outlineWidth: 5, outlineColor: "#9333ea", outlineOffset: 3 } as const;
const blueChild = { position: "absolute", left: -30, top: -30, width: 160, height: 120, backgroundColor: "#0044ff" } as const;
const blueFill = (cx: { fillStyle: string; fillRect: (x: number, y: number, w: number, h: number) => void }, size: { width: number; height: number }) => {
  cx.fillStyle = "#0044ff";
  cx.fillRect(0, 0, size.width, size.height);
};
const SOLID_BLUE = "fn shade(uv: vec2f) -> vec4f { return vec4f(0.0, 0.267, 1.0, 1.0); }";

function App() {
  const presses = signal(0), blurs = signal(0), shRing = signal(true);
  return (
    <View testID="root" style={{ position: "absolute", left: 0, top: 0, right: 0, bottom: 0, backgroundColor: "#ffffff" }}>
      <View testID="sq" style={{ position: "absolute", left: 40, top: 40, width: 100, height: 60, overflow: "hidden", backgroundColor: "#ffffff", ...O }}>
        <View style={blueChild} />
      </View>
      <View testID="rnd" style={{ position: "absolute", left: 40, top: 150, width: 100, height: 60, borderRadius: 20, overflow: "hidden", backgroundColor: "#ffffff", ...O }}>
        <View style={blueChild} />
      </View>
      <View testID="sh" style={{ position: "absolute", left: 40, top: 260, width: 100, height: 60, borderRadius: 20, overflow: "hidden", backgroundColor: "#ffffff", boxShadow: "0 4px 12px rgba(0,0,0,0.4)", ...O }} />
      <View testID="foc" focusWithinStyle={O} style={{ position: "absolute", left: 40, top: 380, width: 240, height: 84, borderRadius: 16, overflow: "hidden", backgroundColor: "#ffffff" }}>
        <Input testID="field" style={{ width: 200, height: 40, margin: 12, backgroundColor: "#eeeeee", fontSize: 16 }} onBlur={() => blurs.set(blurs() + 1)} />
      </View>
      <View testID="act" activeStyle={O} onPress={() => presses.set(presses() + 1)} style={{ position: "absolute", left: 40, top: 530, width: 160, height: 60, borderRadius: 16, overflow: "hidden", backgroundColor: "#ffffff" }} />
      <Text style={{ position: "absolute", left: 40, top: 660 }}>{`presses:${presses()}`}</Text>
      <Text style={{ position: "absolute", left: 40, top: 700 }}>{`blurs:${blurs()}`}</Text>
      <Canvas testID="cvs" draw={blueFill} style={{ position: "absolute", left: 270, top: 40, width: 100, height: 60, borderRadius: 20, overflow: "hidden", ...O }} />
      <Canvas testID="cvsOff" draw={blueFill} style={{ position: "absolute", left: 270, top: 120, width: 100, height: 60, borderRadius: 20, overflow: "hidden" }} />
      <ShaderEffect testID="shZero" source={SOLID_BLUE} paused maxSampleOffset={0} style={{ position: "absolute", left: 270, top: 200, width: 100, height: 60, borderRadius: 20, overflow: "hidden", backgroundColor: "#ffffff", ...(shRing() ? O : {}) }} />
      <ShaderEffect testID="shOver" source={SOLID_BLUE} paused maxSampleOffset={24} style={{ position: "absolute", left: 270, top: 290, width: 100, height: 60, borderRadius: 20, overflow: "hidden", backgroundColor: "#ffffff", ...(shRing() ? O : {}) }} />
      <View testID="shToggle" onPress={() => shRing.set(!shRing())} style={{ position: "absolute", left: 40, top: 740, width: 160, height: 44, backgroundColor: "#eeeeee" }} />
      <Text style={{ position: "absolute", left: 220, top: 748 }}>{`shring:${shRing() ? 1 : 0}`}</Text>
    </View>
  );
}

mount(App);
