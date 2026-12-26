import { mount, signal, View } from "nsh";

function App() {
  const big = signal(false);
  return (
    <View testID="root" style={{ position: "absolute", left: 0, top: 0, width: 390, height: 844, backgroundColor: "#ffffff" }}>
      <View
        testID="anim_box"
        style={{
          position: "absolute", left: 20, top: 60, width: 180, height: 90,
          backgroundColor: "#cfe3ff",
          borderBottomWidth: big() ? 8 : 2,
          borderStyle: "dashed",
          borderColor: "#333333",
          transitionProperty: "border-width",
          transitionDuration: 1200,
        }}
      />
      <View testID="start_anim" onPress={() => big.set(!big())} style={{ position: "absolute", left: 20, top: 180, width: 110, height: 34, backgroundColor: "#2255cc", borderRadius: 4, alignItems: "center", justifyContent: "center" }} />
    </View>
  );
}
mount(App);
