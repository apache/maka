import { mount, signal, Text, View } from "nsh";

function Box(p: { id: string; x: number; y: number; style: any }) {
  return (
    <View testID={p.id} style={{
      position: "absolute", left: p.x, top: p.y, width: 150, height: 64,
      backgroundColor: "#cfe3ff", ...p.style,
    }} />
  );
}

function PartA() {
  return (
    <>
      <Box id="b_bot" x={14} y={24} style={{ borderBottomWidth: 3, borderStyle: "dashed", borderColor: "#333333" }} />
      <Box id="b_topdot" x={208} y={24} style={{ borderTopWidth: 4, borderStyle: "dotted", borderColor: "#dd3333" }} />
      <Box id="b_adj" x={14} y={116} style={{ borderTopWidth: 3, borderRightWidth: 4, borderStyle: "dashed", borderColor: "#1d4ed8" }} />
      <Box id="b_fourcol" x={208} y={116} style={{
        borderWidth: 3, borderStyle: "dashed",
        borderTopColor: "#e02020", borderRightColor: "#20a040", borderBottomColor: "#2060e0", borderLeftColor: "#b020b0",
      }} />
      <Box id="b_trans" x={14} y={208} style={{
        borderWidth: 4, borderStyle: "dashed",
        borderTopColor: "rgba(220,30,30,0.5)", borderRightColor: "rgba(30,160,60,0.5)",
        borderBottomColor: "rgba(32,96,224,0.5)", borderLeftColor: "rgba(176,32,176,0.5)",
      }} />
      <Box id="b_round" x={208} y={208} style={{ borderRadius: 16, borderBottomWidth: 4, borderLeftWidth: 2, borderStyle: "dashed", borderColor: "#333333" }} />
      <Box id="b_unif" x={14} y={300} style={{ borderWidth: 3, borderStyle: "dashed", borderColor: "#333333" }} />
      <Box id="b_solid" x={208} y={300} style={{ borderBottomWidth: 5, borderTopWidth: 2, borderColor: "#333333" }} />
    </>
  );
}

function PartB() {
  return (
    <>
      <Box id="b_bot" x={14} y={24} style={{ borderBottomWidth: 6, borderStyle: "dotted", borderColor: "#333333" }} />
      <Box id="b_topdot" x={208} y={24} style={{ borderTopWidth: 4, borderStyle: "dotted", borderColor: "#dd3333" }} />
      <Box id="b_adj" x={14} y={116} style={{ borderTopWidth: 3, borderRightWidth: 4, borderStyle: "dashed", borderColor: "#1d4ed8" }} />
      <Box id="b_fourcol" x={208} y={116} style={{
        borderWidth: 3, borderStyle: "dashed",
        borderTopColor: "#e02020", borderRightColor: "#20a040", borderBottomColor: "#2060e0", borderLeftColor: "#b020b0",
      }} />
      <Box id="b_trans" x={14} y={208} style={{
        borderWidth: 4, borderStyle: "dashed",
        borderTopColor: "rgba(220,30,30,0.5)", borderRightColor: "rgba(30,160,60,0.5)",
        borderBottomColor: "rgba(32,96,224,0.5)", borderLeftColor: "rgba(176,32,176,0.5)",
      }} />
      <Box id="b_round" x={208} y={208} style={{ borderRadius: 16, borderBottomWidth: 4, borderLeftWidth: 2, borderStyle: "dashed", borderColor: "#333333" }} />
      <Box id="b_unif" x={14} y={300} style={{ borderWidth: 3, borderStyle: "dashed", borderColor: "#333333" }} />
      <Box id="b_solid" x={208} y={300} style={{ borderBottomWidth: 5, borderTopWidth: 2, borderColor: "#333333" }} />
    </>
  );
}

function App() {
  const b = signal(false);
  return (
    <View testID="root" style={{ position: "absolute", left: 0, top: 0, width: 390, height: 844, backgroundColor: "#ffffff" }}>
      {b() ? <PartB /> : <PartA />}
      <View testID="toggle" onPress={() => b.set(!b())} style={{ position: "absolute", left: 14, top: 390, width: 100, height: 30, backgroundColor: "#2255cc", borderRadius: 4, alignItems: "center", justifyContent: "center" }}>
        <Text style={{ fontSize: 11, color: "#ffffff" }}>{"toggle border"}</Text>
      </View>
    </View>
  );
}
mount(App);
