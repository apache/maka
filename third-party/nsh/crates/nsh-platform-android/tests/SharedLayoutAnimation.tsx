import { LayoutAnimation, mount, signal, Text, View } from "nsh";

const slow = { type: "linear", duration: 2000 } as const;

/** A tile that opens into a large view (`sharedElement`) in an update that
 * can also run a layout animation, which moves the bar. The probes lie
 * under where the large view and the bar end: each counts a press until
 * the move covers it. `new` is another view made in that update. */
function App() {
  const open = signal(false);
  const large = signal(0), bar = signal(0), made = signal(0);
  const toggle = (animated: boolean) => {
    if (animated) LayoutAnimation.configureNext({ duration: 2000, update: slow });
    open.set(!open());
  };
  return (
    <View style={{ flex: 1, backgroundColor: "#ffffff" }}>
      <Text style={{ position: "absolute", left: 20, top: 60 }}>{`large=${large()} bar=${bar()} new=${made()}`}</Text>
      <View style={{ position: "absolute", left: 20, top: 100, width: 240, height: 240, backgroundColor: "#eeeeee" }}>
        <View
          testID="large-probe"
          onPress={() => large.set(large() + 1)}
          style={{ position: "absolute", left: 180, top: 180, width: 40, height: 40, backgroundColor: "#dddddd" }}
        />
        {open() ? (
          <View
            testID="large"
            sharedElement="tile"
            sharedTransition={slow}
            sharedResize="clip"
            onPress={() => {}}
            style={{ position: "absolute", left: 0, top: 0, width: 240, height: 240, backgroundColor: "#3366cc" }}
          />
        ) : (
          <View
            testID="tile"
            sharedElement="tile"
            sharedTransition={slow}
            sharedResize="clip"
            style={{ position: "absolute", left: 0, top: 0, width: 64, height: 64, backgroundColor: "#3366cc" }}
          />
        )}
      </View>
      {open() ? (
        <View
          testID="new"
          onPress={() => made.set(made() + 1)}
          style={{ position: "absolute", left: 280, top: 280, width: 40, height: 40, backgroundColor: "#33aa66" }}
        />
      ) : null}
      <View
        testID="bar-probe"
        onPress={() => bar.set(bar() + 1)}
        style={{ position: "absolute", left: 200, top: 360, width: 40, height: 40, backgroundColor: "#dddddd" }}
      />
      <View
        onPress={() => {}}
        style={{ position: "absolute", left: 20, top: 360, width: open() ? 240 : 64, height: 40, backgroundColor: "#cc6633" }}
      />
      <View testID="animated" onPress={() => toggle(true)} style={{ position: "absolute", left: 20, top: 420, width: 100, height: 44, backgroundColor: "#cccccc" }} />
      <View testID="plain" onPress={() => toggle(false)} style={{ position: "absolute", left: 140, top: 420, width: 100, height: 44, backgroundColor: "#cccccc" }} />
    </View>
  );
}

mount(() => <App />);
