import { mount, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Input } from "nsh/base";

mount(() => <Window id="main">{() => (
  <View style={{ padding: 10, gap: 4 }}>
    <View testID="row" style={{ height: 20 }}><Text>Alpha</Text><Text>Beta</Text></View>
    <View testID="row" style={{ height: 20 }}><Text>Gamma</Text></View>
    <View testID="row" style={{ height: 20 }} />
    <Text testID="paragraph">
      See <Text style={{ fontWeight: "bold" }}>bold</Text> and <Text onPress={() => {}}>more</Text> here
    </Text>
    <Text testID="inline">a<View style={{ width: 10, height: 10 }}><Text>b</Text></View>c</Text>
    <View testID="box" style={{ height: 60 }}>
      <Text>Shown</Text>
      <View style={{ height: 20, visibility: "hidden" }}><Text>Ghost</Text></View>
      <Text>a<Text style={{ visibility: "hidden" }}>b</Text>c</Text>
    </View>
    <View testID="clip" style={{ height: 20, overflow: "hidden" }}>
      <Text>In</Text>
      <Text style={{ position: "absolute", top: 40 }}>Out</Text>
    </View>
    <Text testID="spaced">{"  padded  "}</Text>
    <View testID="labelled" accessibilityLabel="Label" style={{ height: 20 }}><Text>Body</Text></View>
    <View testID="form" style={{ height: 60 }}>
      <Text>Name</Text>
      <Input testID="field" defaultValue="typed" style={{ height: 36 }} />
    </View>
  </View>
)}</Window>);
