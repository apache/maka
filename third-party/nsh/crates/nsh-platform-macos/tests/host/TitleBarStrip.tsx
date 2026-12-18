// Controls in the strip of a hidden title bar, a stop of the keyboard and
// ones that are not, and a control below it. `TitleBarStrip.test.tsx` runs it on
// the macOS host.
import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

function App() {
  const pressed = signal("none");
  const box = { flex: 1, height: 28, alignItems: "center", justifyContent: "center", backgroundColor: "#e5e5e5" } as const;
  const control = (name: string, focusable: boolean) => (
    <View focusable={focusable} onPress={() => pressed.set(name)} style={box}>
      <Text>{name}</Text>
    </View>
  );
  return (
    <View style={{ flex: 1, backgroundColor: "white" }}>
      {/* Past the traffic lights, which take the first 80 points. */}
      <View style={{ height: 40, paddingLeft: 120, flexDirection: "row", alignItems: "center", gap: 8 }}>
        {control("Stop", true)}
        {control("Plain", false)}
      </View>
      <View style={{ flex: 1, padding: 16 }}>{control("Below", false)}</View>
      <Text>{`Pressed: ${pressed()}`}</Text>
    </View>
  );
}

mount(() => (
  <Window id="main" titleBar={{ style: "hidden", height: 40 }}>
    {App}
  </Window>
));
