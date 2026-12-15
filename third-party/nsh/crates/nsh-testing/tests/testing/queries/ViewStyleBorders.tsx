import { mount, Text, View } from "nsh";
import { Window } from "nsh/desktop";

mount(() => <Window id="main">{() => (
  <View testID="panel" style={{ opacity: 0.5 }}>
    <View
      testID="framed"
      style={{
        borderRadius: 8,
        borderTopLeftRadius: 2,
        borderWidth: 1,
        borderLeftWidth: 3,
        borderColor: "#ff0000",
        borderLeftColor: "#00ff00",
      }}
    >
      <Text>Framed</Text>
    </View>
    <View testID="square">
      <Text>Square</Text>
    </View>
  </View>
)}</Window>);
