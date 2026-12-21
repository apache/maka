import { Text, View, signal } from "nsh";

// A shared element's content follows its moving frame: laid out at both
// ends and moved from one layout to the other by default (or with
// `sharedResize="layout"`), clipped to it with `"clip"`, or scaled to it
// with `"scale"`, on both ends of a `sharedBounds` pair too. Either way each
// end, and the views in it, settle at their own frames.
function App() {
  const open = signal(false);
  const fast = { type: "timing", duration: 1 } as const;
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <View testID="toggle" onPress={() => open.set(!open())}>
        <Text>{open() ? "Close" : "Open"}</Text>
      </View>
      {() =>
        open() ? (
          <View style={{ flexDirection: "row" }}>
            <View testID="photo-large" sharedElement="photo" sharedResize="scale" sharedTransition={fast} style={{ width: 200, height: 150 }}>
              <View style={{ width: 200, height: 150, backgroundColor: "#3366ff" }} />
            </View>
            <View testID="card-large" sharedBounds="card" sharedResize="clip" sharedTransition={fast} style={{ width: 120, height: 200, borderRadius: 12 }}>
              <Text>Card detail</Text>
            </View>
            <View testID="note-large" sharedElement="note" sharedResize="layout" sharedTransition={fast} style={{ width: 80, height: 80, padding: 10, borderRadius: 16 }}>
              <View testID="note-fill" style={{ flex: 1, backgroundColor: "#33aa66" }} />
            </View>
          </View>
        ) : (
          <View style={{ flexDirection: "row" }}>
            <View testID="photo-small" sharedElement="photo" sharedResize="scale" sharedTransition={fast} style={{ width: 40, height: 30 }}>
              <View style={{ width: 40, height: 30, backgroundColor: "#3366ff" }} />
            </View>
            <View testID="card-small" sharedBounds="card" sharedResize="scale" sharedTransition={fast} style={{ width: 60, height: 40, borderRadius: 8 }}>
              <Text>Card</Text>
            </View>
            <View testID="note-small" sharedElement="note" sharedTransition={fast} style={{ width: 30, height: 30, padding: 5, borderRadius: 4 }}>
              <View testID="note-fill" style={{ flex: 1, backgroundColor: "#33aa66" }} />
            </View>
          </View>
        )
      }
    </View>
  );
}

export default App;
