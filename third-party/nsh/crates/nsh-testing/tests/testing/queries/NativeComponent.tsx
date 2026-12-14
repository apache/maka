import { mount, nativeComponent, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

const Toggle = nativeComponent<
  { checked: boolean; title?: string },
  { change: { checked: boolean } }
>("acme.toggle", { props: ["checked", "title"], events: ["change"] });

const checked = signal(false);
const titled = signal(true);

mount(() => <Window id="main">{() => (
  <View>
    <Toggle
      testID="wifi"
      style={{ width: 48, height: 24 }}
      checked={checked()}
      title={titled() ? "Wi-Fi" : undefined}
      onChange={(e) => checked.set(e.checked)}
    />
    <Text>{checked() ? "on" : "off"}</Text>
    <View testID="plain" style={{ width: 10, height: 10 }} />
    <View onPress={() => titled.set(false)}><Text>Untitle</Text></View>
  </View>
)}</Window>);
