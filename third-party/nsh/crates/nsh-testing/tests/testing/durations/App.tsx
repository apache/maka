import { host, mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

function Hold(props: { id: string; delay: number }) {
  return (
    <View
      testID={props.id}
      delayLongPress={props.delay}
      onPress={() => {}}
      onLongPress={() => {}}
    >
      <Text>{props.id}</Text>
    </View>
  );
}

function App() {
  const result = signal("(none)");
  const call = (name: string) => () => {
    host.call(name, null, { timeout: 300 }).then(
      (value) => result.set(`${name}: ${JSON.stringify(value)}`),
      (e: Error) => result.set(`${name}: rejected: ${e.message}`),
    );
  };
  return (
    <View style={{ flex: 1 }}>
      <Hold id="hold-valid" delay={50} />
      <Hold id="hold-infinity" delay={Infinity} />
      <Hold id="hold-max" delay={3.4e38} />
      <Hold id="hold-1e22" delay={1e22} />
      <View onPress={call("timerInfinity")} accessibilityLabel="timer infinity">
        <Text>timer infinity</Text>
      </View>
      <View onPress={call("timerHuge")} accessibilityLabel="timer huge">
        <Text>timer huge</Text>
      </View>
      <View onPress={call("timer1e22")} accessibilityLabel="timer 1e22">
        <Text>timer 1e22</Text>
      </View>
      <View onPress={call("timerAfterHuge")} accessibilityLabel="timer normal after huge">
        <Text>timer normal after huge</Text>
      </View>
      <View onPress={call("echo")} accessibilityLabel="echo">
        <Text>echo</Text>
      </View>
      <Text>{`result: ${result()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
