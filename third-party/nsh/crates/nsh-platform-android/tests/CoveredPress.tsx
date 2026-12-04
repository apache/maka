import { Sheet } from "nsh/base";
import { mount, signal, Text, View } from "nsh";

/** A sheet over its backdrop, and a plain view and a text over a button: a
 * press on a part of the panel (or of the view on top) that takes no presses
 * is none of the backdrop's (or the button's), as on iOS and the web (#3866). A
 * press on a text in a button still presses the button. */
function App() {
  const open = signal(false);
  const closes = signal("none");
  const under = signal(0);
  const button = signal(0);
  return (
    <View style={{ flex: 1, paddingTop: 64, backgroundColor: "#ffffff" }}>
      <Text>{`Open: ${open() ? "yes" : "no"}`}</Text>
      <Text>{`Closed by: ${closes()}`}</Text>
      <Text>{`Under: ${under()}`}</Text>
      <Text>{`Button: ${button()}`}</Text>
      <View testID="show" onPress={() => open.set(true)} style={{ padding: 12, marginTop: 12, backgroundColor: "#dddddd" }}>
        <Text>Show</Text>
      </View>
      <View style={{ width: 200, height: 80, marginTop: 12 }}>
        <View
          testID="under"
          onPress={() => under.set(under() + 1)}
          style={{ position: "absolute", top: 0, right: 0, bottom: 0, left: 0, backgroundColor: "#dddddd" }}
        />
        <View
          testID="cover"
          style={{ position: "absolute", top: 0, right: 0, bottom: 0, left: 0, backgroundColor: "#bbccdd" }}
        />
      </View>
      <View style={{ width: 200, height: 80, marginTop: 12 }}>
        <View
          onPress={() => under.set(under() + 1)}
          style={{ position: "absolute", top: 0, right: 0, bottom: 0, left: 0, backgroundColor: "#dddddd" }}
        />
        <Text testID="coverText" style={{ position: "absolute", top: 0, right: 0, bottom: 0, left: 0 }}>
          Caption
        </Text>
      </View>
      <Sheet
        open={open()}
        side="bottom"
        onOpenChange={(e) => {
          closes.set(e.reason);
          open.set(e.open);
        }}
      >
        <View style={{ height: 300, alignItems: "center", justifyContent: "center", gap: 16 }}>
          <Text testID="label">Tap me</Text>
          <View testID="plain" style={{ width: 120, height: 40, backgroundColor: "#eeeeee" }} />
          <View testID="button" onPress={() => button.set(button() + 1)} style={{ padding: 12, backgroundColor: "#dddddd" }}>
            <Text testID="buttonLabel">Press</Text>
          </View>
        </View>
      </Sheet>
    </View>
  );
}

mount(App);
