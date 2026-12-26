import { Animated, createAnimatedValue, mount, signal, Text, View } from "nsh";

/** Skewed views, which take the touches where they are drawn, and their looks beside each other. */
function App() {
  const heard = signal("none");
  const leaning = signal(false);
  const lean = createAnimatedValue(0);
  const box = { width: 72, height: 72, backgroundColor: "#fcd34d", borderWidth: 2, borderColor: "#b45309" } as const;
  const stage = { width: 200, height: 100, backgroundColor: "#e5e7eb" } as const;
  const shape = { position: "absolute", left: 50, top: 0, width: 100, height: 100, backgroundColor: "#60a5fa" } as const;
  return (
    <View style={{ flex: 1, paddingTop: 64, paddingHorizontal: 40, gap: 28, backgroundColor: "#ffffff" }}>
      <Text>{`Heard: ${heard()}`}</Text>
      <Text>{`Leaning: ${leaning() ? "yes" : "no"}`}</Text>
      <View testID="x" onPress={() => heard.set("behind x")} style={stage}>
        <View testID="shape-x" onPress={() => heard.set("skewX")} style={{ ...shape, transform: "skewX(45deg)" }} />
      </View>
      <View testID="y" onPress={() => heard.set("behind y")} style={{ ...stage, height: 200 }}>
        <View testID="shape-y" onPress={() => heard.set("skewY")} style={{ ...shape, top: 50, transform: "skewY(45deg)" }} />
      </View>
      <View style={{ flexDirection: "row", gap: 32 }}>
        <View style={{ ...box, borderRadius: 16, overflow: "hidden", transform: "skewX(-20deg)" }}>
          <View style={{ width: 72, height: 30, backgroundColor: "#ef4444" }} />
        </View>
        <View style={{ ...box, boxShadow: "0 4px 12px rgba(0,0,0,0.5)", transform: "rotate(30deg) skewX(20deg) scale(0.8)" }}>
          <Text>Text</Text>
        </View>
        <View style={{ ...box, transform: "perspective(300px) rotateY(40deg) skewY(15deg)" }} />
      </View>
      <View style={{ flexDirection: "row", gap: 32 }}>
        <View style={{ ...box, transformOrigin: "top left", transform: "skewX(20deg)" }} />
        <View
          testID="lean"
          onPress={() => {
            leaning.set(!leaning());
            Animated.timing(lean, { toValue: 20, duration: 200 }).start();
          }}
          style={{ ...box, transitionProperty: "transform", transitionDuration: 200, transform: leaning() ? "skewX(-20deg)" : "skewX(0deg)" }}
        />
        <View style={{ ...box, transform: [{ skewX: lean }] }} />
      </View>
    </View>
  );
}

mount(() => <App />);
