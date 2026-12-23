import { mount, Text, View } from "nsh";
import { Window } from "nsh/desktop";

mount(() => <Window id="main">{() => (
  <View testID="panel" style={{ padding: 10, width: 200, height: 100, overflow: "hidden" }}>
    <View testID="row" style={{ flexDirection: "row", height: 40 }}>
      <View testID="icon" style={{ width: 20, height: 20 }} />
      <Text testID="label">Hi</Text>
    </View>
    <View testID="wide" style={{ width: 300, height: 20 }} />
    <View testID="ghost" style={{ width: 20, height: 20, visibility: "hidden" }}>
      <View testID="inner" style={{ width: 10, height: 10 }} />
    </View>
  </View>
)}</Window>);
