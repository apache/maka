import { mount, Overlay, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

function App() {
  const outside = signal("none");
  const menus = signal(0);
  return (
    <View style={{ flex: 1 }}>
      <View testID="button" style={{ position: "absolute", left: 256, top: 16, width: 52, height: 28 }} onPress={() => {}}>
        <Text>Button</Text>
      </View>
      <Overlay
        onPressOutside={(e) => outside.set(`${e.pagePosition.x} ${e.pagePosition.y}`)}
        style={{ width: 0, height: 0 }}
      />
      <View
        testID="row"
        style={{ position: "absolute", left: 10, top: 140, width: 100, height: 28 }}
        onContextMenu={() => menus.set(menus() + 1)}
      >
        <Text>Row</Text>
      </View>
      <Text style={{ position: "absolute", left: 10, top: 100 }}>{`Outside: ${outside()}`}</Text>
      <Text style={{ position: "absolute", left: 10, top: 180 }}>{`Menus: ${menus()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
