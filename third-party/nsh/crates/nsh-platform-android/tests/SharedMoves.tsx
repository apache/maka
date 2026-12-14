import { computed, mount, signal, Text, View } from "nsh";

const spring = { type: "spring", stiffness: 380, damping: 39 } as const;

/** A tile that opens into a large view (`sharedElement`) and a card that
 * opens into its detail (`sharedBounds`). The views around them are
 * layout-only, so Android mounts them without a view of their own: the
 * moves restack the views inside them. Each view closes on a press. A
 * probe lies under where the large view ends, another under where the
 * detail showed: a view that stopped short of its end leaves its probe
 * uncovered, and one stuck at the detail's size covers the other. */
function App() {
  const tile = signal(false);
  const card = signal(false);
  const probes = signal(0);
  const slot = computed(() => !tile());
  return (
    <View style={{ flex: 1, padding: 24, paddingTop: 64, gap: 24, backgroundColor: "#ffffff" }}>
      <Text>{`tile=${tile()} card=${card()} probes=${probes()}`}</Text>
      <View style={{ height: 160 }}>
        <View
          testID="tile-probe"
          onPress={() => probes.set(probes() + 1)}
          style={{ position: "absolute", left: 0, top: 0, width: 80, height: 80, backgroundColor: "#eeeeee" }}
        />
        {tile() ? (
          <View style={{ flex: 1, flexDirection: "row" }}>
            <View
              testID="large"
              sharedElement="tile"
              sharedTransition={spring}
              onPress={() => tile.set(false)}
              style={{ height: 160, flexGrow: 1, backgroundColor: "#3366cc" }}
            />
          </View>
        ) : null}
      </View>
      <View style={{ height: 64, width: 96, flexDirection: "row" }}>
        {slot() ? (
          <View
            testID="tile"
            sharedElement="tile"
            sharedTransition={spring}
            onPress={() => tile.set(true)}
            style={{ height: 64, flexGrow: 1, backgroundColor: "#3366cc" }}
          />
        ) : null}
      </View>
      <View style={{ height: 232, gap: 8 }}>
        <View
          testID="probe"
          onPress={() => probes.set(probes() + 1)}
          style={{ position: "absolute", left: 0, right: 0, bottom: 0, height: 80, backgroundColor: "#eeeeee" }}
        />
        {card() ? (
          <View
            testID="detail"
            sharedBounds="card"
            sharedTransition={spring}
            onPress={() => card.set(false)}
            style={{ flex: 1, backgroundColor: "#cc6633" }}
          />
        ) : (
          <View style={{ flexDirection: "row", gap: 8 }}>
            <View
              testID="card"
              sharedBounds="card"
              sharedTransition={spring}
              onPress={() => card.set(true)}
              style={{ height: 72, flexGrow: 1, flexBasis: 0, backgroundColor: "#cc6633" }}
            />
            <View style={{ height: 72, flexGrow: 1, flexBasis: 0, backgroundColor: "#999999" }} />
          </View>
        )}
      </View>
    </View>
  );
}

mount(() => <App />);
