import { host, mount, signal, Text, View } from "nsh";

/** Two fingers at once: one drags a pan with nothing to do with the other,
 * which holds a view that keeps its touches (a blocking JS responder). */
function App() {
  const end = signal("none");
  const grants = signal(0);
  return (
    <View style={{ flex: 1, paddingTop: 40 }}>
      <View role="button" onPress={() => host.call("fingersDown")} style={{ height: 28 }}><Text>Down</Text></View>
      <View role="button" onPress={() => host.call("fingersUp")} style={{ height: 28 }}><Text>Up</Text></View>
      <Text>{`end:${end()}`}</Text>
      <Text>{`grants:${grants()}`}</Text>
      <View style={{ flexDirection: "row", height: 400 }}>
        <View
          testID="pan"
          style={{ flex: 1, backgroundColor: "#eeeeee" }}
          onPanEnd={(e) => end.set(`${e.cancelled ? "cancelled" : "ended"}:${Math.round(e.translation.y)}`)}
        />
        <View
          testID="index"
          style={{ width: 32 }}
          onStartShouldSetResponder={() => true}
          onResponderTerminationRequest={() => false}
          onResponderGrant={() => {
            grants.set(grants() + 1);
            return true;
          }}
        />
      </View>
    </View>
  );
}

mount(() => <App />);
