import { mount, type NativeComponentRef, nativeComponent, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

const Toggle = nativeComponent<
  { checked: boolean; title?: string },
  { change: { checked: boolean } }
>("acme.toggle", { props: ["checked", "title"], events: ["change"] });

const checked = signal(false);
const titled = signal(true);
const mounted = signal(true);
const duplicated = signal(false);

let toggle: NativeComponentRef | undefined;
let bt: NativeComponentRef | undefined;

mount(() => <Window id="main">{() => (
  <View>
    {() =>
      mounted() ? (
        <Toggle
          ref={(node) => (toggle = node)}
          testID="wifi"
          style={{ width: 48, height: 24 }}
          checked={checked()}
          title={titled() ? "Wi-Fi" : undefined}
          onChange={(e) => {
            checked.set(e.checked);
            toggle?.command("ack", { checked: e.checked });
          }}
        />
      ) : null
    }
    {() =>
      duplicated() ? (
        <Toggle
          testID="wifi"
          style={{ width: 48, height: 24 }}
          checked={false}
        />
      ) : null
    }
    <Toggle
      ref={(node) => (bt = node)}
      testID="bt"
      style={{ width: 48, height: 24 }}
      checked={false}
    />
    <Text>{checked() ? "on" : "off"}</Text>
    <View testID="plain" style={{ width: 10, height: 10 }} />
    <View onPress={() => toggle?.command("pulse")}><Text>Pulse</Text></View>
    <View onPress={() => toggle?.command("seek", { seconds: 3 })}><Text>Seek</Text></View>
    <View onPress={() => bt?.command("scan")}><Text>Scan</Text></View>
    <View onPress={() => mounted.set(!mounted())}><Text>ToggleMount</Text></View>
    <View onPress={() => duplicated.set(!duplicated())}><Text>ToggleDup</Text></View>
    <View onPress={() => titled.set(false)}><Text>Untitle</Text></View>
  </View>
)}</Window>);
