// A case of the API's test suite (docs/dev/compatibility.md): the month
// a `Calendar` and a `DatePicker` of `nsh/base` show while they have no
// value (`defaultMonth`, an ISO date in the month), and a value's month
// coming first.
import { Text, View } from "nsh";
import { Calendar, DatePicker } from "nsh/base";

const draw = (tag: string) => (item: { kind: string; value: number; date?: string }) =>
  <Text>{item.kind === "day" ? `${tag}${item.date}` : `${tag}${item.kind}:${item.value}`}</Text>;

function App() {
  return (
    <View style={{ flex: 1, paddingTop: 20 }}>
      <Calendar defaultMonth="2027-03-20" renderItem={draw("A")} />
      <Calendar defaultValue="2026-12-17" defaultMonth="2027-03-20" renderItem={draw("B")} />
      <DatePicker
        defaultMonth="2028-02-01"
        accessibilityLabel="Month"
        renderItem={draw("P")}
        trigger={<View testID="month-trigger" style={{ height: 30 }}><Text>MonthTrigger</Text></View>}
      />
    </View>
  );
}

export default App;
