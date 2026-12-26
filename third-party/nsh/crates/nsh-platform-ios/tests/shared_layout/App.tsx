import { LayoutAnimation, List, mount, signal, Text, View } from "nsh";

const slow = { type: "linear", duration: 12000 } as const;

/** A tile that opens into a large view (`sharedElement`, magenta) in an
 * update that can also run a layout animation, which widens the bar (cyan)
 * and slides the list's rows. The yellow view and the list's first row
 * (green) are made in that update too. */
function App() {
  const open = signal(false);
  const toggle = (animated: boolean) => {
    if (animated) LayoutAnimation.configureNext({ duration: 12000, update: slow });
    open.set(true);
  };
  return (
    <View testID="root" style={{ flex: 1, backgroundColor: "#ffffff" }}>
      <View testID="animated" onPress={() => toggle(true)} style={{ position: "absolute", left: 20, top: 60, width: 100, height: 40 }}>
        <Text>Animated</Text>
      </View>
      <View testID="plain" onPress={() => toggle(false)} style={{ position: "absolute", left: 140, top: 60, width: 100, height: 40 }}>
        <Text>Plain</Text>
      </View>
      <Text style={{ position: "absolute", left: 260, top: 60 }}>{open() ? "opened" : "closed"}</Text>
      {open() ? (
        <View
          sharedElement="tile"
          sharedTransition={slow}
          sharedResize="clip"
          style={{ position: "absolute", left: 20, top: 110, width: 240, height: 240, backgroundColor: "#ff00ff" }}
        />
      ) : (
        <View
          sharedElement="tile"
          sharedTransition={slow}
          sharedResize="clip"
          style={{ position: "absolute", left: 20, top: 110, width: 60, height: 60, backgroundColor: "#ff00ff" }}
        />
      )}
      {open() ? (
        <View style={{ position: "absolute", left: 280, top: 110, width: 40, height: 40, backgroundColor: "#ffff00" }} />
      ) : null}
      <View style={{ position: "absolute", left: 20, top: 370, width: open() ? 240 : 60, height: 40, backgroundColor: "#00ffff" }} />
      <List each={open() ? [0, 1, 2] : [1, 2]} style={{ position: "absolute", left: 20, top: 430, width: 240, height: 160 }}>
        {(row) => (
          <View style={{ height: 40, flexDirection: "row", justifyContent: row() === 0 ? "flex-end" : "flex-start" }}>
            <View style={{ width: 40, height: 40, backgroundColor: row() === 0 ? "#00ff00" : row() === 1 ? "#0000ff" : "#dddddd" }} />
          </View>
        )}
      </List>
    </View>
  );
}

mount(() => <App />);
