import { mount, signal, Text, View } from "nsh";
import { Sheet } from "nsh/base";

/** A bottom sheet that closes on a swipe, with a list index beside its body:
 * a view that keeps its touches (a blocking JS responder), not a scroll view. */
function App() {
  const open = signal(true);
  const closes = signal(0);
  return (
    <View style={{ flex: 1, paddingTop: 80 }}>
      <Text>{`closes:${closes()}`}</Text>
      <Sheet
        open={open()}
        closeOnSwipe
        onOpenChange={(e) => {
          if (!e.open) {
            closes.set(closes() + 1);
            open.set(false);
          }
        }}
        popupStyle={{ backgroundColor: "#ffffff", height: 500 }}
        backdropStyle={{ backgroundColor: "rgba(0,0,0,0.4)" }}
      >
        <View style={{ flex: 1, flexDirection: "row" }}>
          <View testID="body" style={{ flex: 1 }}>
            <Text>Sheet body</Text>
          </View>
          <View
            testID="index"
            style={{ width: 32 }}
            onStartShouldSetResponder={() => true}
            onResponderTerminationRequest={() => false}
            onResponderGrant={() => true}
          >
            <Each of={"ABCDEFGHIJKLMNOPQRSTUVWXYZ".split("")}>
              {(letter) => <Text style={{ height: 18, textAlign: "center" }}>{letter()}</Text>}
            </Each>
          </View>
        </View>
      </Sheet>
    </View>
  );
}

mount(() => <App />);
