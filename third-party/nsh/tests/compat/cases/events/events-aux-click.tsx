// A case of the API's test suite (docs/dev/compatibility.md): a view that
// listens to `onAuxClick` hears non-primary mouse clicks after `onMouseUp`
// (desktops, the terminal and the web). Its script checks the platform is
// asked.
import { Text, View, signal } from "nsh";

function App() {
  const aux = signal("none");
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <View
        testID="aux"
        style={{ height: 120, marginLeft: 20 }}
        onAuxClick={(e) =>
          aux.set(
            `${e.button}${e.button === "other" ? `:${e.nativeButton}` : ""} at ${e.position.x},${e.pagePosition.y}`,
          )
        }
      />
      <Text>Aux: {aux()}</Text>
    </View>
  );
}

export default App;
