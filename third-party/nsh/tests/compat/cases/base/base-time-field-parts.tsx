// A case of the API's test suite (docs/dev/compatibility.md): `TimeField`
// of `nsh/base` down to the second (`precision`) on a twelve-hour clock
// (`hourCycle`): its segments drawn by the app (`renderSegment`, given
// which one it is and what it shows), each segment and `:` styled by its
// class and inline style.
import { Text, View, signal } from "nsh";
import { TimeField } from "nsh/base";

function App() {
  const time = signal("21:05:07");
  return (
    <View style={{ flex: 1, paddingTop: 20, gap: 4 }}>
      <Text>{`Clock ${time()}`}</Text>
      <TimeField
        value={time()}
        onChange={({ value }) => time.set(value)}
        precision="second"
        hourCycle="h12"
        accessibilityLabel="Clock"
        class="flex-row h-[30px]"
        segmentClass="bg-[#a00000]"
        segmentStyle={{ opacity: 0.7 }}
        separatorClass="bg-[#00a000]"
        separatorStyle={{ opacity: 0.4 }}
        renderSegment={(s) => <Text>{`S${s.segment}=${s.label}`}</Text>}
      />
    </View>
  );
}

export default App;
